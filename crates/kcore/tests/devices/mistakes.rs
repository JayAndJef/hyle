//! Tests of the tests. Each one damages what the kernel tells the IOMMU, or what the IOMMU
//! reads, and shows that somebody notices.

use crate::fault::{COMMANDS, Fault, Sort};
use crate::numbers::*;
use crate::os::{Os, Subject};
use crate::sequences::{Spaces, sequence};

const DISK: u64 = 24;
const OTHER: u64 = 25;
const AT: u64 = 0x1000_0000;

/// A short program in which everything happens once that a kernel can get wrong.
fn tour(subject: Subject, fault: Option<Fault>) -> Result<(), String> {
    tour_on(&Scene::with_iommu(), subject, fault)
}

/// The same on another computer.
pub fn tour_on(scene: &Scene, subject: Subject, fault: Option<Fault>) -> Result<(), String> {
    let scene = Scene {
        areas: vec![(0x0040, 0x3f_f000, 2)],
        ..scene.clone()
    };
    let mut os = Os::boot(&scene, subject, fault);
    let mut calls: Vec<(u64, Vec<u64>)> = vec![
        (RETYPE, vec![POOL, DEVICE_SPACE, 0, 2, 70]),
        (RETYPE, vec![POOL, PAGE, 0, 2, 60]),
        (RETYPE, vec![POOL, PAGE_TABLE, 0, 6, 80]),
        (CONNECT_DEVICE, vec![DEVICES, DISK, 70]),
    ];
    calls.extend([80, 81, 82].map(|table| (MAP_TABLE, vec![table, 70, AT])));
    calls.extend([83, 84, 85].map(|table| (MAP_TABLE, vec![table, 71, AT])));
    calls.extend([
        (MAP_PAGE, vec![60, 70, AT, READ | WRITE]),
        (MAP_PAGE, vec![61, 71, AT, READ]),
        (MESSAGE_OF, vec![INTERRUPTS, 128, DEVICES, DISK]),
        (MESSAGE_OF, vec![INTERRUPTS, 175, DEVICES, DISK]),
        // Another space for the same device, and back.
        (CONNECT_DEVICE, vec![DEVICES, DISK, 71]),
        (CONNECT_DEVICE, vec![DEVICES, DISK, 70]),
        // A number goes to another device.
        (CONNECT_DEVICE, vec![DEVICES, OTHER, 71]),
        (MESSAGE_OF, vec![INTERRUPTS, 128, DEVICES, OTHER]),
        // A Page, and then a table, goes away and comes back.
        (UNMAP, vec![60]),
        (MAP_PAGE, vec![60, 70, AT, READ]),
        (UNMAP, vec![81]),
        // The connection ends, and another device gets its number.
        (CONNECT_DEVICE, vec![DEVICES, OTHER, 0]),
        (CONNECT_DEVICE, vec![DEVICES, 32, 70]),
        (CONNECT_DEVICE, vec![DEVICES, 0x40, 71]),
        (REVOKE, vec![70]),
        (CONNECT_DEVICE, vec![DEVICES, OTHER, 71]),
        (REVOKE, vec![POOL]),
    ]);
    for (number, arguments) in calls {
        let error = os.try_to_call(number, &arguments, 1000)?;
        assert_eq!(error, 0, "{number} {arguments:x?}");
    }
    Ok(())
}

/// Without a mistake, nobody complains.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn the_tour_is_right() {
    tour(Subject::Pretend, None).unwrap();
    tour(Subject::Core, None).unwrap();
}

/// Checks which of these are not noticed, neither with the stand-in nor with the core.
#[track_caller]
fn unnoticed(faults: impl IntoIterator<Item = Fault>, harmless: &[Fault]) {
    let faults: Vec<Fault> = faults.into_iter().collect();
    for subject in [Subject::Pretend, Subject::Core] {
        let is_missed = |fault: &&Fault| tour(subject, Some(**fault)).is_ok();
        let missed: Vec<Fault> = faults.iter().filter(is_missed).copied().collect();
        assert_eq!(missed, harmless, "{subject:?}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_missing_step_is_noticed() {
    let writes = [Sort::Message, Sort::Memory, Sort::Interrupts];
    unnoticed(writes.map(Fault::LeaveOut), &[]);
    unnoticed(COMMANDS.map(Fault::LeaveOut), &[]);
    unnoticed(writes.map(Fault::LeaveOutLast), &[]);
    unnoticed(COMMANDS.map(Fault::LeaveOutLast), &[]);
}

/// Every order of two sorts of steps. The harmless ones have a reason in the manual.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_wrong_order_is_noticed() {
    use Sort::*;
    // The right order is: messages, entries of devices, and then the commands in the order of
    // `COMMANDS`.
    let all = [
        Message,
        Memory,
        Interrupts,
        ForgetDevice,
        ForgetPages,
        ForgetMessages,
        Wait,
    ];
    let mut wrong = Vec::new();
    for (index, late) in all.into_iter().enumerate() {
        for early in &all[index + 1..] {
            wrong.push(Fault::Before(*early, late));
        }
    }
    let harmless = [
        // Tables of messages are written while nobody uses them, or for one who may see both.
        Fault::Before(Memory, Message),
        Fault::Before(Interrupts, Message),
        Fault::Before(ForgetDevice, Message),
        Fault::Before(ForgetPages, Message),
        // Both parts of an entry work without the other one.
        Fault::Before(Interrupts, Memory),
        // The messages of a device are remembered apart from its translations. And before this
        // command, the table for them is right already: a device that loses its connection
        // finds only empty entries in its old table.
        Fault::Before(ForgetMessages, Memory),
        Fault::Before(ForgetMessages, Interrupts),
        Fault::Before(ForgetMessages, ForgetDevice),
        Fault::Before(ForgetMessages, ForgetPages),
    ];
    let is_missed = |fault: &Fault| tour(Subject::Pretend, Some(*fault)).is_ok();
    let missed: Vec<Fault> = wrong.into_iter().filter(is_missed).collect();
    let missed: Vec<_> = { missed.iter() }
        .filter(|fault| !harmless.contains(fault))
        .collect();
    assert!(missed.is_empty(), "nobody notices {missed:?}");
}

/// Every bit of what the kernel writes, apart from those without a meaning.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_wrong_bit_is_noticed() {
    // Table 17: 4:1, 6:5, 8:7 and 63 are ignored, and 59 matters only for devices that
    // translate by themselves.
    let ignored = [1, 2, 3, 4, 5, 6, 7, 8, 59, 63];
    unnoticed((0..64).map(Fault::Page), &ignored.map(Fault::Page));
    // Table 18: the same, but 59 is reserved.
    let ignored = [1, 2, 3, 4, 5, 6, 7, 8, 63];
    unnoticed((0..64).map(Fault::Table), &ignored.map(Fault::Table));
    // Table 7: SE and Cache, and `IoCtl` = 10, which looks ports up in the tables. A wrong
    // domain is noticed, because the commands name another one.
    let memory = |bit| Fault::Step(Sort::Memory, bit);
    unnoticed((0..128).map(memory), &[97, 100, 101].map(memory));
    let interrupts = |bit| Fault::Step(Sort::Interrupts, bit);
    unnoticed((0..64).map(interrupts), &[]);
    // Table 20: SupIOPF, for an entry that is not in use, leaves out reports. Bit 2 chooses
    // the processor with the lowest priority among one.
    let message = |bit| Fault::Step(Sort::Message, bit);
    unnoticed((0..32).map(message), &[message(2)]);
}

#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn a_wrong_bit_in_a_command_is_noticed() {
    for sort in [Sort::ForgetDevice, Sort::ForgetMessages] {
        unnoticed((0..128).map(|bit| Fault::Step(sort, bit)), &[]);
    }
    let pages = |bit| Fault::Step(Sort::ForgetPages, bit);
    // Without bit 62 of the address, the range is the lower half of all addresses (table 14).
    // That is enough for tables with four levels.
    unnoticed((0..128).map(pages), &[pages(126)]);
    // A wait can write any number to any address, and hold up later commands. The code that
    // waits must know where to look, which is not a matter of the IOMMU.
    let missed: Vec<u32> = (0..128)
        .filter(|bit| tour(Subject::Pretend, Some(Fault::Step(Sort::Wait, *bit))).is_ok())
        .collect();
    let free: Vec<u32> = (1..52).chain(64..128).collect();
    assert_eq!(missed, free);
}

/// The random sequences find the mistakes in the order of steps too, without a tour.
#[test]
#[cfg_attr(miri, ignore = "the core has no part in this")]
fn random_sequences_notice_missing_steps() {
    for sort in COMMANDS {
        for fault in [Fault::LeaveOut(sort), Fault::LeaveOutLast(sort)] {
            let mut seeds = 0..40;
            let found = seeds.any(|seed| {
                sequence(seed, Spaces::OfDevices, Subject::Pretend, Some(fault)).is_err()
            });
            assert!(found, "nobody notices {fault:?}");
        }
    }
}
