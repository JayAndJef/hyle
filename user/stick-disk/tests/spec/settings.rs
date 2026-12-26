//! The words of the start page, and how the program ends without the right ones.

use partitions::{Id, Wanted};
use stick_disk::{End, Mistake, Settings, Useless};

use crate::image::{DISK_TEXT, PART_TEXT};

fn read<'a>(words: &[&'a str]) -> (Result<Settings, Useless>, Vec<Mistake<'a>>) {
    let mut mistakes = Vec::new();
    let settings = Settings::read(words.iter().copied(), |mistake| mistakes.push(mistake));
    (settings, mistakes)
}

fn id(text: &str) -> Id {
    Id::parse(text).unwrap()
}

#[test]
fn both_numbers_are_read() {
    let disk = format!("boot-disk={DISK_TEXT}");
    let part = format!("partition={PART_TEXT}");
    let (settings, mistakes) = read(&[&disk, "drivers=1"]);
    assert_eq!(settings.unwrap().wanted, Wanted::BootDisk(id(DISK_TEXT)));
    assert!(mistakes.is_empty());
    let (settings, _) = read(&["drivers=1", &part]);
    assert_eq!(settings.unwrap().wanted, Wanted::Partition(id(PART_TEXT)));
    // "Both: only `partition` counts."
    for words in [[&*disk, &*part, "drivers=1"], [&*part, &*disk, "drivers=1"]] {
        let (settings, mistakes) = read(&words);
        assert_eq!(settings.unwrap().wanted, Wanted::Partition(id(PART_TEXT)));
        assert!(mistakes.is_empty());
    }
    // "As text, capital and small letters mean the same."
    let capital = format!("boot-disk={}", DISK_TEXT.to_uppercase());
    let (settings, _) = read(&[&capital, "drivers=1"]);
    assert_eq!(settings.unwrap().wanted, Wanted::BootDisk(id(DISK_TEXT)));
}

#[test]
fn there_are_one_to_eight_drivers() {
    let disk = format!("boot-disk={DISK_TEXT}");
    for number in 1..=8 {
        let drivers = format!("drivers={number}");
        let (settings, mistakes) = read(&[&disk, &drivers]);
        assert_eq!(settings.unwrap().drivers, number);
        assert!(mistakes.is_empty());
    }
    for wrong in ["0", "9", "", "x", "-1", "18446744073709551617", "1.0", " 1"] {
        let drivers = format!("drivers={wrong}");
        let (settings, mistakes) = read(&[&disk, &drivers]);
        assert_eq!(settings.unwrap_err().end().code(), 3, "{wrong:?}");
        assert_eq!(mistakes, [Mistake::WrongValue(&drivers)]);
    }
}

#[test]
fn without_a_setting_it_ends() {
    let (settings, _) = read(&["drivers=1"]);
    assert_eq!(settings.unwrap_err().end().code(), 2);
    let disk = format!("boot-disk={DISK_TEXT}");
    let (settings, _) = read(&[&disk]);
    assert_eq!(settings.unwrap_err().end().code(), 3);
    // As at `nvme`, "a setting that is no number of this kind" uses nothing.
    for name in ["partition", "boot-disk"] {
        let word = format!("{name}=5d1c");
        let (settings, mistakes) = read(&[&word, "drivers=1"]);
        assert_eq!(settings.unwrap_err().end().code(), 2);
        assert_eq!(mistakes, [Mistake::WrongValue(&word)]);
    }
}

#[test]
fn an_unknown_name_is_reported_and_ignored() {
    let disk = format!("boot-disk={DISK_TEXT}");
    let words = [
        &*disk,
        "interrupt=130",
        "drivers=2",
        "Drivers=3",
        "nonsense",
    ];
    let (settings, mistakes) = read(&words);
    assert_eq!(settings.unwrap().drivers, 2);
    let expected = ["interrupt=130", "Drivers=3", "nonsense"].map(Mistake::Unknown);
    assert_eq!(mistakes, expected);
}

#[test]
fn the_codes_are_those_of_the_page() {
    assert_eq!(End::NoStick.code(), 2);
    assert_eq!(End::CannotStart.code(), 3);
}
