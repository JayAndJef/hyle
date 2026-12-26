//! Which disk is used: every decision, without a program.

use init::plan::Driver;
use init::search::{End, Finder, How, Reason, Search, Step};
use partitions::Id;
use proptest::prelude::*;
use protocol::pci::{Device, Place};
use settings::DiskPartition;

const ID: Id = Id::from_bytes([0x5d; 16]);
const BOOT: Id = Id::from_bytes([0xb0; 16]);

fn device(place: u16, maker: u16, model: u16, class: u32) -> Device {
    let place = Place(place);
    Device {
        place,
        maker,
        model,
        class,
    }
}

fn virtio(place: u16) -> Device {
    device(place, 0x1af4, 0x1042, 0x01_0000)
}

fn nvme(place: u16) -> Device {
    device(place, 0x144d, 0xa808, 0x01_0802)
}

/// Has a finder look at these devices.
fn search(
    setting: DiskPartition,
    boot_disk: Option<Id>,
    has_nvme: bool,
    devices: &[Device],
) -> Search {
    let mut finder = Finder::new(setting, boot_disk, has_nvme);
    for device in devices {
        finder.add(device);
    }
    finder.finish()
}

/// A search among so many NVMe disks, at the places from 1 on.
fn among(count: u16) -> Search {
    let devices: Vec<_> = (1..=count).map(nvme).collect();
    search(DiskPartition::Is(ID), None, true, &devices)
}

fn run(place: u16, how: How) -> Step {
    let place = Place(place);
    Step::Run { place, how }
}

fn take_back(place: u16, is_off: bool) -> Step {
    let place = Place(place);
    Step::TakeBack { place, is_off }
}

/// The table "The first of these rules that fits decides".
#[test]
fn the_first_rule_that_fits_decides() {
    let (none, id) = (DiskPartition::NotSet, DiskPartition::Is(ID));
    let (wrong, unknown) = (DiskPartition::Wrong, DiskPartition::Unknown);
    let boot = Some(BOOT);
    let both = [virtio(1), nvme(2)];
    let use_virtio = Step::Use {
        place: Place(1),
        driver: Driver::Virtio,
    };
    let serve = run(2, How::Serve);
    let by_id = format!("partition={ID}");
    let by_boot = format!("boot-disk={BOOT}");
    for (setting, boot_disk, devices, step, word) in [
        // A mistake comes before everything else.
        (
            wrong,
            None,
            &both[..],
            Step::Nothing(Reason::WrongSetting),
            None,
        ),
        (
            wrong,
            boot,
            &both[1..],
            Step::Nothing(Reason::WrongSetting),
            None,
        ),
        (
            wrong,
            None,
            &both[..1],
            Step::Nothing(Reason::WrongSetting),
            None,
        ),
        // No virtio disk counts if a partition is named.
        (id, None, &both, serve, Some(&by_id)),
        (id, boot, &both, serve, Some(&by_id)),
        (id, boot, &both[..1], Step::Nothing(Reason::NoNvme), None),
        // If nobody knows whether one is named, only this rule counts.
        (unknown, boot, &both, use_virtio, None),
        (
            unknown,
            boot,
            &both[1..],
            Step::Nothing(Reason::UnknownSetting),
            None,
        ),
        (unknown, boot, &[], Step::Nothing(Reason::NoVirtio), None),
        // Otherwise it comes first.
        (none, None, &both, use_virtio, None),
        (none, boot, &both, use_virtio, None),
        (none, boot, &both[1..], serve, Some(&by_boot)),
        (
            none,
            None,
            &both[1..],
            Step::Nothing(Reason::UnknownDisk),
            None,
        ),
        (none, None, &[], Step::Nothing(Reason::NoVirtio), None),
        (none, boot, &[], Step::Nothing(Reason::NoVirtio), None),
    ] {
        let search = search(setting, boot_disk, true, devices);
        assert_eq!(search.step(), step, "{setting:?} {boot_disk:?} {devices:?}");
        assert_eq!(search.setting(), word.map(String::as_str));
    }
}

#[test]
fn disks_are_known_by_their_numbers() {
    let boot = Some(BOOT);
    let find = |device| search(DiskPartition::NotSet, boot, true, &[device]).step();
    for model in [0x1042, 0x1001] {
        let place = Place(9);
        let driver = Driver::Virtio;
        // The class does not matter.
        let step = find(device(9, 0x1af4, model, 0));
        assert_eq!(step, Step::Use { place, driver });
    }
    assert_eq!(find(device(9, 0x1af4, 7, 0x01_0802)), run(9, How::Serve));
    let nothing = Step::Nothing(Reason::NoVirtio);
    for other in [
        // A network card, a disk of somebody else, and disks that are not NVMe.
        device(9, 0x1af4, 0x1041, 0x02_0000),
        device(9, 0x8086, 0x1042, 0x01_0000),
        device(9, 0x144d, 0xa808, 0x01_0801),
        device(9, 0x144d, 0xa808, 0x01_0601),
        device(9, 0x144d, 0xa808, 0x02_0802),
    ] {
        assert_eq!(find(other), nothing, "{other:?}");
    }
}

#[test]
fn the_first_virtio_disk_ends_the_search_for_devices() {
    let mut finder = Finder::new(DiskPartition::NotSet, Some(BOOT), true);
    for device in [nvme(1), nvme(2)] {
        finder.add(&device);
        assert!(!finder.is_done());
    }
    finder.add(&virtio(3));
    assert!(finder.is_done());
    finder.add(&virtio(4));
    let step = finder.finish().step();
    let place = Place(3);
    let driver = Driver::Virtio;
    assert_eq!(step, Step::Use { place, driver });
    assert!(Finder::new(DiskPartition::Wrong, None, true).is_done());
}

#[test]
fn without_the_driver_there_are_no_nvme_disks() {
    let nothing = Step::Nothing(Reason::NoDriver);
    let (none, id) = (DiskPartition::NotSet, DiskPartition::Is(ID));
    let boot = Some(BOOT);
    for (setting, boot_disk) in [(id, None), (id, boot), (none, boot)] {
        let devices = [nvme(1), nvme(2)];
        assert_eq!(search(setting, boot_disk, false, &devices).step(), nothing);
    }
    // A virtio disk does not need it.
    let step = search(none, boot, false, &[nvme(1), virtio(2)]).step();
    let place = Place(2);
    let driver = Driver::Virtio;
    assert_eq!(step, Step::Use { place, driver });
}

#[test]
fn a_single_disk_is_not_looked_at_first() {
    let mut search = among(1);
    assert_eq!(search.step(), run(1, How::Serve));
    search.run_ended(End::Serves, false);
    let place = Place(1);
    let driver = Driver::Nvme;
    assert_eq!(search.step(), Step::Use { place, driver });
    // Nothing changes that any more.
    search.run_ended(End::Failed, true);
    search.taken_back();
    assert_eq!(search.step(), Step::Use { place, driver });
}

/// The table "until a driver has offered the service `disk` for the first time, nothing is tried
/// twice", for every end that a driver can have.
#[test]
fn what_follows_from_each_end() {
    let fits = End::Ended(0);
    // Whether the driver runs to look, how it ends, and whether it has reset the disk itself.
    for (count, end, has_reset) in [
        (2, fits, Some(true)),
        (2, End::Ended(2), Some(true)),
        (1, End::Ended(2), Some(true)),
        // Without `look=yes`, a driver never ends with 0 on purpose.
        (1, fits, Some(false)),
        (2, End::Ended(1), Some(false)),
        (1, End::Ended(1), Some(false)),
        (2, End::Ended(3), Some(false)),
        (1, End::Ended(3), Some(false)),
        (2, End::Ended(357), Some(false)),
        (2, End::Failed, Some(false)),
        (1, End::Failed, Some(false)),
        (2, End::NotStarted, None),
        (1, End::NotStarted, None),
    ] {
        for is_limited in [false, true] {
            for reset in [
                End::Ended(0),
                End::Ended(1),
                End::Ended(2),
                End::Ended(3),
                End::Failed,
                End::NotStarted,
            ] {
                let mut search = among(count);
                search.run_ended(end, is_limited);
                match has_reset {
                    Some(true) => {
                        assert_eq!(search.step(), take_back(1, true));
                        search.taken_back();
                    }
                    Some(false) => {
                        // Its RAM is not free yet, not even with an IOMMU: a program can still
                        // have the device.
                        assert_eq!(search.step(), take_back(1, false));
                        search.taken_back();
                        assert_eq!(search.step(), run(1, How::Reset));
                        search.run_ended(reset, is_limited);
                        let is_off = reset == End::Ended(0) || is_limited;
                        assert_eq!(search.step(), take_back(1, is_off));
                        search.taken_back();
                    }
                    None => {}
                }
                let next = if count == 2 {
                    run(2, How::Look)
                } else if end == End::Ended(2) {
                    Step::Nothing(Reason::NoneFits)
                } else {
                    Step::Nothing(Reason::Unreadable)
                };
                assert_eq!(search.step(), next, "{end:?} {reset:?}");
            }
        }
    }
}

/// Goes through the search, up to the driver that serves. The looks end like this, one after the
/// other, and each reset works.
fn look(ends: &[End]) -> Search {
    let mut search = among(u16::try_from(ends.len()).unwrap());
    for (disk, end) in (1..).zip(ends) {
        assert_eq!(search.step(), run(disk, How::Look));
        search.run_ended(*end, true);
        loop {
            match search.step() {
                Step::TakeBack { .. } => search.taken_back(),
                Step::Run {
                    how: How::Reset, ..
                } => search.run_ended(End::Ended(0), true),
                _ => break,
            }
        }
    }
    search
}

#[test]
fn the_only_disk_that_fits_is_used() {
    let (fits, other) = (End::Ended(0), End::Ended(2));
    for (ends, disk) in [
        ([fits, other, other], 1),
        ([other, fits, other], 2),
        ([other, other, fits], 3),
    ] {
        let mut search = look(&ends);
        assert_eq!(search.step(), run(disk, How::Serve));
        search.run_ended(End::Serves, true);
        let place = Place(disk);
        let driver = Driver::Nvme;
        assert_eq!(search.step(), Step::Use { place, driver });
    }
}

/// A disk that cannot be read could be the original, and the one that fits its backup. A reset
/// that has worked says nothing about what is on it.
#[test]
fn a_disk_that_nobody_knows_makes_all_others_useless() {
    let (fits, other) = (End::Ended(0), End::Ended(2));
    for unknown in [
        End::Ended(1),
        End::Ended(3),
        End::Ended(357),
        End::Failed,
        End::NotStarted,
    ] {
        for (ends, reason) in [
            ([unknown, fits, other], Reason::Unreadable),
            ([fits, other, unknown], Reason::Unreadable),
            ([other, unknown, other], Reason::Unreadable),
            ([fits, unknown, fits], Reason::SeveralFit),
        ] {
            assert_eq!(look(&ends).step(), Step::Nothing(reason), "{ends:?}");
        }
    }
    assert_eq!(look(&[other; 3]).step(), Step::Nothing(Reason::NoneFits));
}

/// One can be a copy of the other.
#[test]
fn two_disks_that_fit_are_none() {
    for (count, fitting) in [(2, [1, 2]), (4, [1, 3]), (4, [3, 4])] {
        let mut search = among(count);
        for disk in 1..=count {
            // All of them are looked at, also after the second one.
            assert_eq!(search.step(), run(disk, How::Look));
            let code = if fitting.contains(&disk) { 0 } else { 2 };
            search.run_ended(End::Ended(code), false);
            search.taken_back();
        }
        assert_eq!(search.step(), Step::Nothing(Reason::SeveralFit));
    }
}

/// It has said 0 at the first look, and cannot serve then.
#[test]
fn no_other_disk_takes_the_place_of_the_one_that_fits() {
    let mut search = among(2);
    for code in [0, 2] {
        search.run_ended(End::Ended(code), true);
        search.taken_back();
    }
    assert_eq!(search.step(), run(1, How::Serve));
    search.run_ended(End::Ended(2), true);
    assert_eq!(search.step(), take_back(1, true));
    search.taken_back();
    assert_eq!(search.step(), Step::Nothing(Reason::NoneFits));
}

#[test]
fn a_report_that_fits_no_step_changes_nothing() {
    let mut search = among(2);
    search.taken_back();
    assert_eq!(search.step(), run(1, How::Look));
    search.run_ended(End::Failed, false);
    search.run_ended(End::Ended(0), false);
    assert_eq!(search.step(), take_back(1, false));
    for reason in [
        Reason::WrongSetting,
        Reason::NoVirtio,
        Reason::NoNvme,
        Reason::UnknownDisk,
        Reason::UnknownSetting,
        Reason::NoDriver,
        Reason::NoneFits,
        Reason::Unreadable,
        Reason::SeveralFit,
    ] {
        assert!(!reason.to_string().is_empty());
    }
}

fn end() -> impl Strategy<Value = End> {
    prop_oneof![
        3 => Just(End::Ended(0)),
        3 => Just(End::Ended(2)),
        1 => (0..5_u64).prop_map(End::Ended),
        1 => Just(End::Failed),
        1 => Just(End::NotStarted),
        3 => Just(End::Serves),
    ]
}

proptest! {
    /// Whatever the drivers do, the search ends soon, tries nothing twice, and uses a disk only
    /// if no other one has said that it fits too.
    #[test]
    fn every_search_ends(
        count in 1..6_u16,
        ends in prop::collection::vec((end(), any::<bool>()), 40),
    ) {
        let mut search = among(count);
        let mut ends = ends.into_iter();
        let mut runs = Vec::new();
        let mut fitting = Vec::new();
        let mut is_certain = true;
        loop {
            match search.step() {
                Step::Run { place, how } => {
                    prop_assert!(!runs.contains(&(place, how)) || how == How::Reset);
                    let earlier = runs.iter().filter(|run| **run == (place, how)).count();
                    // Once after the look, and once after it could not serve.
                    prop_assert!(earlier < 2);
                    runs.push((place, how));
                    let (end, is_limited) = ends.next().unwrap();
                    // Only a driver that serves offers its service.
                    let end = if end == End::Serves && how != How::Serve {
                        End::Failed
                    } else {
                        end
                    };
                    if (how, end) == (How::Look, End::Ended(0)) {
                        fitting.push(place);
                    }
                    is_certain &= how != How::Look || [End::Ended(0), End::Ended(2)].contains(&end);
                    search.run_ended(end, is_limited);
                }
                Step::TakeBack { .. } => search.taken_back(),
                Step::Use { place, driver } => {
                    prop_assert_eq!(driver, Driver::Nvme);
                    let expected = if count == 1 { vec![] } else { vec![place] };
                    prop_assert_eq!(fitting, expected);
                    prop_assert!(is_certain);
                    prop_assert_eq!(runs.last(), Some(&(place, How::Serve)));
                    break;
                }
                Step::Nothing(reason) => {
                    prop_assert_eq!(reason == Reason::SeveralFit, fitting.len() > 1);
                    break;
                }
            }
        }
        // Everybody was asked.
        for place in 1..=count {
            let how = if count == 1 { How::Serve } else { How::Look };
            prop_assert!(runs.contains(&(Place(place), how)));
        }
    }
}
