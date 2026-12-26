//! Which disks are tried, and what a look at several of them leads to.

use std::collections::BTreeSet;

use protocol::{pci, programs};
use runtime::start::PANICKED;

use crate::computer::{
    Act, BOOT_DISK, CRASHES, Conf, Disk, HANGS, PARTITION, SERVES, Setup, Started, exits,
};

fn start(disks: &[Disk]) -> Started {
    Setup::new(disks).start()
}

/// How many combinations of `count` things there are, each from 0 to `kinds` − 1.
pub fn combinations(kinds: usize, count: usize) -> impl Iterator<Item = Vec<usize>> {
    let total = kinds.pow(u32::try_from(count).unwrap());
    (0..total).map(move |mut number| {
        let digits = (0..count).map(|_| {
            let digit = number % kinds;
            number /= kinds;
            digit
        });
        digits.collect()
    })
}

/// "The first of these rules that fits decides: `disk.partition` in `system.conf` names a
/// partition: all NVMe disks. No virtio disk. There is a virtio disk: the first one. The
/// bootloader knows the disk: all NVMe disks. None of these: nothing."
#[test]
fn the_first_rule_that_fits_decides() {
    let virtio = Disk::virtio;
    let nvme = Disk::right;
    let boot = BOOT_DISK;
    let named = Conf::partition();
    type Case<'a> = (&'a [Disk], Conf, [u64; 2], Option<usize>);
    let cases: [Case<'_>; 14] = [
        (&[virtio()], Conf::Missing, [0, 0], Some(1)),
        (&[virtio()], Conf::Missing, boot, Some(1)),
        (&[nvme(), virtio()], Conf::Missing, boot, Some(2)),
        (&[nvme(), virtio(), virtio()], Conf::Missing, boot, Some(2)),
        (&[nvme()], Conf::Missing, boot, Some(1)),
        // "Both are 0 if the bootloader does not know it."
        (&[nvme()], Conf::Missing, [0, 0], None),
        (&[], Conf::Missing, boot, None),
        (&[nvme()], named.clone(), [0, 0], Some(1)),
        (&[virtio(), nvme()], named.clone(), boot, Some(2)),
        (&[virtio()], named.clone(), boot, None),
        // No second rule is tried if the first one leads to nothing.
        (&[virtio(), Disk::other()], named.clone(), boot, None),
        (
            &[virtio(), Disk::other(), Disk::other()],
            named.clone(),
            boot,
            None,
        ),
        (&[virtio(), Disk::dead()], named, boot, None),
        (&[], Conf::Missing, [0, 0], None),
    ];
    for (disks, conf, boot_disk, used) in cases {
        let mut setup = Setup::new(disks).conf(conf);
        setup.boot_disk = boot_disk;
        setup.start().check_used(used);
    }
}

/// The driver of a virtio disk that does not work is no reason to try an NVMe disk.
#[test]
fn a_broken_virtio_disk_does_not_lead_to_an_nvme_disk() {
    for act in [exits(1), exits(2), CRASHES, HANGS] {
        let started = start(&[Disk::virtio().serve(act), Disk::right()]);
        let mut drivers = started.drivers();
        drivers.retain(|line| line.ends_with('2'));
        assert!(drivers.is_empty(), "{act:?}: {}", started.report());
    }
}

/// `abi.md`: "Both are 0 if the bootloader does not know it."
#[test]
fn half_a_number_is_a_number() {
    for (boot_disk, text) in [
        ([0x5d, 0], "0000005d-0000-0000-0000-000000000000"),
        (
            [0, 0x0a00_0000_0000_0000],
            "00000000-0000-0000-0000-00000000000a",
        ),
    ] {
        let mut setup = Setup::new(&[Disk::right()]);
        setup.boot_disk = boot_disk;
        let word = crate::rules::boot_word(boot_disk);
        assert_eq!(word, format!("boot-disk={text}"));
        setup.start().check_used(Some(1));
    }
}

/// `partitions.md`: "capital and small letters mean the same". `settings.md`: "The same goes if
/// two lines name different partitions."
#[test]
fn the_partition_can_be_written_in_two_ways() {
    let big = PARTITION.to_uppercase();
    let other = PARTITION.replace("1b4e", "1b4f");
    let used = [
        format!("disk.partition = {big}\n"),
        format!("disk.partition = {big}\ndisk.partition = {PARTITION}\n"),
        format!("disk.partition = {PARTITION}\nlog.priority = 58\n"),
    ];
    for text in used {
        let setup = Setup::new(&[Disk::virtio(), Disk::other(), Disk::right()]);
        setup.conf(Conf::Names(text)).start().check_used(Some(3));
    }
    let mistakes = [
        format!("disk.partition = {PARTITION}\ndisk.partition = {other}\n"),
        format!("disk.partition = {other}\ndisk.partition = {PARTITION}\n"),
        // One digit is missing, or there is one too many.
        format!("disk.partition = {}\n", &PARTITION[1..]),
        format!("disk.partition = {PARTITION}0\n"),
        // "A mistake in `disk.partition` is an exception from the rule that the built-in value
        // counts": also if another line has none.
        format!("disk.partition = {PARTITION}\ndisk.partition = x\n"),
        format!("disk.partition = x\ndisk.partition = {PARTITION}\n"),
        "disk.partition =\n".to_owned(),
        "disk.partition = /dev/nvme0n1p3\n".to_owned(),
    ];
    for text in mistakes {
        for disks in [
            vec![Disk::virtio(), Disk::right()],
            vec![Disk::right()],
            vec![Disk::right(), Disk::other()],
        ] {
            let started = Setup::new(&disks).conf(Conf::Mistake(text.clone())).start();
            started.check_used(None);
            assert_eq!(started.drivers(), [""; 0], "{text}");
        }
    }
}

/// "If `system.conf` cannot be read as a whole, nobody knows whether it names a partition. Then
/// only the rule for the virtio disk counts."
#[test]
fn an_unreadable_file_leaves_only_the_virtio_disk() {
    let bad = Conf::Unreadable(b"disk.time = 60\n\xff\xfe\n".to_vec());
    let virtio = [Disk::right(), Disk::virtio()];
    Setup::new(&virtio)
        .conf(bad.clone())
        .start()
        .check_used(Some(2));
    for disks in [vec![Disk::right()], vec![Disk::right(), Disk::other()]] {
        let started = Setup::new(&disks).conf(bad.clone()).start();
        started.check_used(None);
        assert_eq!(started.drivers(), [""; 0]);
    }
}

/// "Virtio disk: the maker `0x1af4` and the model `0x1042` or `0x1001`. NVMe disk: the class
/// `0x01_0802`."
#[test]
fn only_two_kinds_of_devices_are_disks() {
    let device = |place, maker, model, class| pci::Device {
        place: pci::Place(place),
        maker,
        model,
        class,
    };
    // A network card and a console of the same maker, other disks, and another maker's 0x1042.
    let others = vec![
        device(0x08, 0x1af4, 0x1041, 0x02_0000),
        device(0x10, 0x1af4, 0x1043, 0x07_8000),
        device(0x18, 0x8086, 0x1042, 0x01_0000),
        device(0x20, 0x8086, 0x1001, 0x02_0000),
        device(0x28, 0x144d, 0xa808, 0x01_0801),
        device(0x30, 0x144d, 0xa808, 0x01_0800),
        device(0x38, 0x144d, 0xa808, 0x01_0803),
        device(0x40, 0x8086, 0x2922, 0x01_0601),
        device(0x48, 0x144d, 0xa808, 0x02_0802),
    ];
    for (disks, used) in [
        (vec![], None),
        (vec![Disk::right()], Some(1)),
        (vec![Disk::virtio()], Some(1)),
    ] {
        let mut setup = Setup::new(&disks);
        setup.others.clone_from(&others);
        let started = setup.start();
        started.check_used(used);
        assert_eq!(started.drivers().len(), disks.len(), "{}", started.report());
    }
}

/// "The area with the settings: it starts neither `pci` nor a driver, tells `files` to use RAM,
/// and writes that to the log."
#[test]
fn without_the_area_there_is_no_disk() {
    for disk in [Disk::virtio(), Disk::right()] {
        let mut setup = Setup::new(&[disk]);
        setup.has_area = false;
        let mut started = setup.start();
        started.check_used(None);
        assert!(!started.runs("pci"));
        started.end("files", PANICKED);
        started.check_used(None);
    }
}

/// "With only one disk, it starts the driver at once."
#[test]
fn the_only_disk_is_not_looked_at() {
    let started = start(&[Disk::right().look(CRASHES)]);
    started.check_used(Some(1));
    assert_eq!(started.story(), ["pci", "serve 1", "offer 1", "files yes"]);
}

/// "`init` looks at all of them first, one after another in the order of their places." After
/// each code 0 or 2, it "calls `take_back` and `device_is_off`, and goes on with the next disk".
#[test]
fn every_disk_is_looked_at_before_the_choice() {
    let started = start(&[Disk::other(), Disk::right(), Disk::other()]);
    let expected = [
        "pci",
        "look 1",
        "end 2",
        "back 1",
        "off look 1",
        "look 2",
        "end 0",
        "back 2",
        "off look 2",
        "look 3",
        "end 2",
        "back 3",
        "off look 3",
        "serve 2",
        "offer 2",
        "files yes",
    ];
    assert_eq!(started.story(), expected);
}

/// "Ends with another code, crashes, or has not ended or offered its service after 30 seconds:
/// stops it, calls `take_back`, and starts it once with `reset=yes`, also for 30 seconds at
/// most. It calls `device_is_off` only as after a crash, and goes on with the next disk."
#[test]
fn a_look_without_an_answer_leads_to_one_reset() {
    for look in [exits(1), exits(3), CRASHES, HANGS, exits(1).late(29_000)] {
        for reset in [exits(0), exits(1), exits(2), exits(3), CRASHES, HANGS] {
            for is_limited in [false, true] {
                let bad = Disk::right().look(look).reset(reset);
                let setup = Setup::new(&[bad, Disk::right()]).limited(is_limited);
                let started = setup.start();
                started.check_used(None);
                let end = |act: Act| {
                    let code = act.ends.map(|(_, code)| format!("end {code}"));
                    code.unwrap_or("stop".to_owned())
                };
                let mut expected = [
                    "pci",
                    "look 1",
                    &end(look),
                    "back 1",
                    "reset 1",
                    &end(reset),
                ]
                .map(str::to_owned)
                .to_vec();
                // The table does not say in which order these three come.
                let mut after = vec!["back 1"];
                if reset == exits(0) || is_limited {
                    after.extend(["off look 1", "off reset 1"]);
                }
                let count = after.len();
                after.extend(["look 2", "end 0", "back 2", "off look 2", "files no"]);
                expected.extend(after.iter().map(|line| (*line).to_owned()));
                let mut story = started.story();
                story[6..6 + count].sort();
                assert_eq!(story, expected, "{look:?} {reset:?} {is_limited}");
            }
        }
    }
}

/// "If the code is 0 for exactly one and 2 for all others, `init` starts the driver for this
/// disk. Otherwise it uses none, and writes the reason to the log." This tries every mixture of
/// five kinds of disks, up to three of them, in any order.
#[test]
fn exactly_one_must_fit_and_all_others_must_not() {
    let kinds = [
        Disk::right(),
        Disk::other(),
        Disk::right().look(exits(1)),
        Disk::right().look(CRASHES),
        Disk::stuck(),
    ];
    for count in 2..=3 {
        for mixture in combinations(kinds.len(), count) {
            let disks: Vec<_> = mixture.iter().map(|kind| kinds[*kind].clone()).collect();
            let fits: Vec<_> = (0..count).filter(|index| mixture[*index] == 0).collect();
            let is_clear = mixture.iter().all(|kind| *kind < 2);
            let used = (fits.len() == 1 && is_clear).then(|| fits[0] + 1);
            let started = start(&disks);
            started.check_used(used);
            let looks = (1..=count).map(|number| format!("look {number}"));
            let drivers = started.drivers();
            let done = drivers.iter().filter(|line| line.starts_with("look"));
            assert!(done.cloned().eq(looks), "{}", started.report());
        }
    }
}

/// The right disk can be anywhere among 1 to 10, and one more disk without an answer changes
/// everything.
#[test]
fn up_to_ten_disks() {
    for count in 1..=10 {
        for right in 1..=count {
            let mut disks = vec![Disk::other(); count];
            disks[right - 1] = Disk::right();
            start(&disks).check_used(Some(right));
            // "if two fit, one can be a copy of the other".
            let mut two = disks.clone();
            two.push(Disk::right());
            start(&two).check_used(None);
            // "nobody knows what is on a disk that has not answered".
            disks.push(Disk::dead());
            start(&disks).check_used(None);
        }
    }
}

/// "If two fit, one can be a copy of the other, and nobody knows what is on a disk that has not
/// answered." The user needs to know which of the two it is.
#[test]
fn the_log_tells_the_reasons_apart() {
    let reason = |disks: &[Disk]| {
        let log = start(disks).log();
        let last = log
            .lines()
            .rfind(|line| line.contains("RAM and will") || line.contains("disk"));
        last.unwrap().to_owned()
    };
    let reasons = BTreeSet::from([
        reason(&[Disk::other(), Disk::other()]),
        reason(&[Disk::right(), Disk::right()]),
        reason(&[Disk::right(), Disk::dead()]),
    ]);
    assert_eq!(reasons.len(), 3, "{reasons:?}");
}

/// "Cannot get the device, because `give_device` or `hand_over` fails: stops it, calls
/// `device_is_off` if only `hand_over` has failed, and goes on with the next disk." What is on
/// this disk stays unknown, so no other one is used.
#[test]
fn a_disk_that_pci_keeps_is_an_unknown_one() {
    for kept in 1..=3 {
        for right in 1..=3 {
            let mut disks = vec![Disk::other(); 3];
            disks[right - 1] = Disk::right();
            let mut setup = Setup::new(&disks);
            setup.not_handed_over.insert(kept);
            let started = setup.start();
            started.check_used(None);
            // The other two are looked at all the same.
            assert_eq!(started.drivers().len(), 2, "{}", started.report());
            let story = started.story();
            assert!(
                story.contains(&"off nobody".to_owned()),
                "{}",
                started.report()
            );
        }
    }
    let mut setup = Setup::new(&[Disk::right()]);
    setup.not_handed_over.insert(1);
    let started = setup.start();
    started.check_used(None);
    assert_eq!(started.drivers(), [""; 0]);
}

/// The same if `give_device` fails. Then `device_is_off` would name a program without a device.
#[test]
fn a_disk_that_the_root_program_keeps_is_an_unknown_one() {
    let is_given =
        |request: &programs::Request| matches!(request, programs::Request::GiveDevice { .. });
    for count in 1..=3 {
        for right in 1..=count {
            let mut disks = vec![Disk::other(); count];
            disks[right - 1] = Disk::right();
            let setup = Setup::new(&disks);
            let given = setup.clone().start().requests(is_given);
            assert_eq!(given.len(), if count == 1 { 1 } else { count + 1 });
            for refused in given {
                let mut setup = setup.clone();
                setup.refused = Some(refused);
                let started = setup.start();
                started.check_used(None);
                let story = started.story();
                assert!(
                    !story.contains(&"off nobody".to_owned()),
                    "{}",
                    started.report()
                );
                let mut looks = started.drivers();
                looks.retain(|line| line.starts_with("look"));
                assert!(looks.len() + 1 >= count, "{}", started.report());
            }
        }
    }
}

/// Any other request can fail too. A disk is unused then, or all is as always.
#[test]
fn one_refused_request_changes_no_rule() {
    let setup = Setup::new(&[Disk::other(), Disk::right().look(exits(0))]);
    let all = setup.clone().start().requests(|_| true);
    // Behind the start of the driver, nothing has to do with the disk.
    for refused in all.into_iter().take(330).step_by(2) {
        let mut setup = setup.clone();
        setup.refused = Some(refused);
        // The first requests are those without which there is no `init`.
        if refused < 12 {
            continue;
        }
        let started = setup.start();
        let used = started.used();
        assert!(used.is_none() || used == Some(2), "{}", started.report());
    }
}

/// `give_device`: "32 other programs have or had a device, and nobody has called `device_is_off`
/// for them: `LimitReached`." Two programs for each disk are kept, so the 17th gets nothing.
#[test]
fn disks_that_never_answer_do_not_keep_the_shells_from_starting() {
    for count in 1..=18_usize {
        for is_limited in [false, true] {
            let setup = Setup::new(&vec![Disk::stuck(); count]).limited(is_limited);
            let started = setup.start();
            started.check_used(None);
            let tried = if is_limited { count } else { count.min(16) };
            assert_eq!(started.drivers().len(), 2 * tried, "{}", started.report());
            // 30 seconds for each run, and nothing else is waited for.
            let longest = 60_000 * u64::try_from(tried).unwrap() + 1_000;
            assert!(started.computer.now() <= longest, "{}", started.report());
        }
    }
}

/// "These ends do not count as crashes." So many disks can fail within a minute, and the last
/// one is still looked at. Later, the driver has all its tries.
#[test]
fn a_failed_look_is_no_crash() {
    let mut disks = vec![Disk::right().look(CRASHES); 7];
    disks.push(Disk::right());
    let started = start(&disks);
    started.check_used(None);
    let last = started.drivers();
    assert_eq!(last.last().map(String::as_str), Some("look 8"));

    // Here `pci` ends four times during the look, and each time the driver is stopped.
    let mut setup = Setup::new(&[Disk::right(), Disk::other()]);
    setup.disks[0].look = vec![HANGS, HANGS, HANGS, exits(0)];
    let mut started = setup
        .fault(200, "pci", 1)
        .fault(500, "pci", 1)
        .fault(900, "pci", 1)
        .start();
    started.check_used(Some(1));
    for _ in 0..4 {
        started.end_now(&[("driver", PANICKED)]);
        started.check_used(Some(1));
    }
    started.end_now(&[("driver", PANICKED)]);
    assert_eq!(started.driver(), None, "{}", started.report());
}

/// `settings.md`: "the settings that begin with `disk.` count for both".
#[test]
fn a_look_has_the_settings_of_the_disk() {
    let conf = Conf::Silent("disk.memory = 700\ndisk.time = 50\ndisk.priority = 53\n".to_owned());
    for disk in [Disk::virtio(), Disk::right()] {
        let setup = Setup::new(&[disk, Disk::other()]);
        let started = setup.conf(conf.clone()).start();
        started.check_used(Some(1));
        let driver = started.driver().unwrap();
        let time = started.computer.root.server().time(driver);
        assert_eq!(time.map(|time| time.get()), Some(50));
    }
}

/// "A driver … has not … offered its service after 30 seconds". One that needs almost all of it
/// is used, and `files` waits for it.
#[test]
fn a_slow_disk_is_used() {
    for after in [10, 5_100, 29_900] {
        let slow = Disk::right()
            .look(exits(0).late(after))
            .serve(SERVES.late(after));
        let started = start(&[Disk::other().look(exits(2).late(after)), slow]);
        started.check_used(Some(2));
        assert!(
            started.computer.now() < 3 * after + 100,
            "{}",
            started.report()
        );
    }
}
