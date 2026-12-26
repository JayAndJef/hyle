//! `disk.partition`, whose mistakes are an exception from the rule that others have.

use partitions::Id;
use proptest::prelude::*;
use settings::{DiskPartition, disk_partition};

use super::*;

const ONE: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca427";
const OTHER: &str = "1b4e28ba-2fa1-41d2-883f-0016d3cca428";

/// Checks the value, and which lines have which mistakes. All else stays as it is built in.
fn check(file: &str, expected: DiskPartition, mistakes: &[(u32, Reason)]) {
    assert_eq!(disk_partition(file.as_bytes()), expected, "{file}");
    let (programs, found) = read_system(file.as_bytes());
    assert_eq!((programs, &found[..]), (table(), mistakes), "{file}");
}

fn one() -> DiskPartition {
    DiskPartition::Is(Id::parse(ONE).unwrap())
}

#[test]
fn without_the_setting_nothing_is_set() {
    for file in ["", "# disk.partition = x", "  # disk.partition", "\n\r\n"] {
        check(file, DiskPartition::NotSet, &[]);
    }
    // Other settings of the disk are others, also if they are wrong.
    let file = b"disk.priority = 0\ndisk = 7\ndisk.part = 7";
    assert_eq!(disk_partition(file), DiskPartition::NotSet);
}

#[test]
fn a_right_number_counts_in_every_form_of_a_line() {
    for file in [
        format!("disk.partition = {ONE}"),
        format!("  disk.partition={ONE}  \r\n"),
        format!("disk.partition = \"{ONE}\"\n"),
        format!("disk.partition = {}", ONE.to_uppercase()),
        // The same partition twice is no contradiction.
        format!(
            "disk.partition = {ONE}\ndisk.partition = {}",
            ONE.to_uppercase()
        ),
    ] {
        check(&file, one(), &[]);
    }
}

#[test]
fn a_wrong_value_is_not_the_same_as_none() {
    for value in [
        "",
        "auto",
        "none",
        "/dev/nvme0n1p3",
        "1b4e28ba",
        "1b4e28ba2fa141d2883f0016d3cca427",
        "1b4e28ba-2fa1-41d2-883f-0016d3cca42",
        "1b4e28ba-2fa1-41d2-883f-0016d3cca4277",
        "1b4e28ba-2fa1-41d2-883f-0016d3cca42g",
        "PARTUUID=1b4e28ba-2fa1-41d2-883f-0016d3cca427",
        "\" 1b4e28ba-2fa1-41d2-883f-0016d3cca427\"",
    ] {
        let file = format!("disk.partition = {value}");
        check(&file, DiskPartition::Wrong, &[(1, Reason::WrongValue)]);
    }
}

#[test]
fn one_wrong_line_is_enough() {
    let wrong = (1, Reason::WrongValue);
    let file = format!("disk.partition = x\ndisk.partition = {ONE}");
    check(&file, DiskPartition::Wrong, &[wrong]);
    let wrong = (2, Reason::WrongValue);
    let file = format!("disk.partition = {ONE}\ndisk.partition = x");
    check(&file, DiskPartition::Wrong, &[wrong]);
}

#[test]
fn two_different_partitions_are_a_mistake() {
    let mistake = (3, Reason::OtherPartition);
    let file = format!("disk.partition = {ONE}\n\ndisk.partition = {OTHER}");
    check(&file, DiskPartition::Wrong, &[mistake]);
    // The first one again changes nothing.
    let file = format!("{file}\ndisk.partition = {ONE}");
    check(&file, DiskPartition::Wrong, &[mistake]);
    let text = Reason::OtherPartition.to_string();
    assert_eq!(text, "an earlier line names another partition");
}

/// Somebody has meant this setting there. So it must not count as not set.
#[test]
fn a_damaged_line_with_this_name_is_a_mistake() {
    let long = format!("disk.partition = {}", "1".repeat(1_100));
    for (file, reason) in [
        (format!("disk.partition {ONE}"), Reason::NoSetting),
        (format!("disk.partition: {ONE}"), Reason::NoSetting),
        ("disk.partition".into(), Reason::NoSetting),
        (format!("Disk.Partition = {ONE}"), Reason::NoSetting),
        (format!("\tdisk.partition = {ONE}"), Reason::NoSetting),
        // Some editors write a mark of the byte order first.
        (format!("\u{feff}disk.partition = {ONE}"), Reason::NoSetting),
        (format!("disk.partition2 = {ONE}"), Reason::UnknownName),
        (long, Reason::LineTooLong),
    ] {
        check(&file, DiskPartition::Wrong, &[(1, reason)]);
    }
}

/// Nobody knows whether it names a partition.
#[test]
fn a_file_that_is_ignored_is_not_the_same_as_none() {
    let line = format!("disk.partition = {ONE}\n");
    let broken = [line.as_bytes(), b"\xff"].concat();
    assert_eq!(disk_partition(&broken), DiskPartition::Unknown);
    let mut long = line.into_bytes();
    long.resize(65_536, b'\n');
    assert_eq!(disk_partition(&long), one());
    long.push(b'\n');
    assert_eq!(disk_partition(&long), DiskPartition::Unknown);
}

proptest! {
    #[test]
    fn any_bytes_get_an_answer(file in prop::collection::vec(any::<u8>(), 0..300)) {
        let _ = disk_partition(&file);
    }

    /// Whenever `system` reports a line with this setting, the value is wrong.
    #[test]
    fn a_reported_line_never_goes_unnoticed(
        parts in prop::collection::vec(
            prop::sample::select(&[
                "disk.partition", "disk.partition = ", ONE, OTHER, "\n", "=", " ", "é", "\"", "#",
                "1b4e28ba",
            ][..]),
            0..12,
        ),
    ) {
        let file = parts.concat();
        let lines: Vec<_> = file.split('\n').collect();
        let (_, mistakes) = read_system(file.as_bytes());
        let is_about = |line: u32| {
            let line = lines[usize::try_from(line).unwrap() - 1];
            line.trim_start().starts_with("disk.partition")
        };
        let is_wrong = mistakes.iter().any(|(line, _)| is_about(*line));
        let found = disk_partition(file.as_bytes());
        prop_assert_eq!(found == DiskPartition::Wrong, is_wrong, "{:?}", mistakes);
    }
}
