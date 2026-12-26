//! Upper and lower case, short names, and names that nobody can see.

use protocol::Error;
use protocol::files::{Create, DISK_FAILED, EntryKind, How, NOT_EMPTY};

use super::image::{self, FAT16};
use super::table::{
    Table, list, listed, look_up, make, make_folder, open, read, remove, rename, values, writing,
};

const FILE: EntryKind = EntryKind::File;

/// Changes the first five characters of a long name on a stick. No test has the same twice.
fn change_name(bytes: &mut [u8], from: &str, to: [u16; 5]) {
    let units: Vec<u8> = from.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut places = bytes
        .windows(10)
        .enumerate()
        .filter(|(_, part)| *part == units);
    let (place, _) = places.next().unwrap();
    assert!(places.next().is_none());
    let to = to.iter().flat_map(|unit| unit.to_le_bytes());
    for (byte, new) in bytes[place..].iter_mut().zip(to) {
        *byte = new;
    }
}

/// The units of a short text.
fn units(text: &str) -> [u16; 5] {
    let units: Vec<u16> = text.encode_utf16().collect();
    units.try_into().unwrap()
}

/// A stick with files that have these names. Each contains its name. Another computer has made it,
/// because Hyle would not make names that differ only in case.
fn with_names(names: &[&str]) -> Table {
    let mut table = Table::new(image::plain(FAT16));
    let made: Vec<_> = (0..names.len())
        .map(|i| format!("{i}{i}{i}{i}{i}"))
        .collect();
    for (name, made) in names.iter().zip(&made) {
        // The rest of the name makes it a long one.
        let made = format!("{made} and more");
        table.job(make(&made)).write(&made, None, name.as_bytes());
    }
    assert!(table.run().iter().all(Result::is_ok));
    let bytes = &mut table.used[0].bytes;
    for (name, made) in names.iter().zip(&made) {
        change_name(bytes, made, units(name));
    }
    table.again();
    table
}

/// The names in the top folder, without the rest that all of them have.
fn starts(ended: &super::table::Ended) -> Vec<String> {
    let names = listed(ended).into_iter();
    names.map(|name| name.replace(" and more", "")).collect()
}

#[test]
fn the_name_that_is_written_the_same_counts() {
    for names in [["Étage", "étage"], ["étage", "Étage"]] {
        let mut table = with_names(&names);
        for name in names {
            table.job(read(&format!("{name} and more"), 0, 100));
        }
        table.job(look_up("ÉTAGE and more"));
        table.job(remove("étAGE and more", FILE));
        table.job(open("ÉTage AND more", writing(Create::IfMissing, true)));
        table.job(make_folder("ÉTAGE and more"));
        let results = table.run();
        assert_eq!(results[0].as_ref().unwrap().1, names[0].as_bytes());
        assert_eq!(results[1].as_ref().unwrap().1, names[1].as_bytes());
        for result in &results[2..] {
            assert_eq!(values(result), Err(Error::NotFound));
        }
    }
}

#[test]
fn the_library_never_changes_another_file() {
    // It would take the first one, whatever the name says.
    let mut table = with_names(&["Étage", "étage", "other"]);
    let before = table.sticks[0].bytes.clone();
    table.job(remove("étage and more", FILE));
    table.job(rename("étage and more", "x"));
    table.job(rename("étage and more", "ÉTAGE AND MORE"));
    table.job(rename("other and more", "étage and more"));
    // Nor would it be alone after the first one is gone.
    table.job(rename("other and more", "Étage and more"));
    table.job(rename("Étage and more", "étage And More"));
    let results = table.run();
    assert_eq!(values(&results[5]), Err(Error::NotFound));
    for result in &results[..5] {
        assert_eq!(values(result), Err(DISK_FAILED));
    }
    assert!(table.used[0].bytes == before);

    table.again();
    table.job(remove("Étage and more", FILE)).job(list(""));
    table.job(remove("étage and more", FILE)).job(list(""));
    let results = table.run();
    assert_eq!(starts(&results[1]), ["other", "étage"]);
    assert_eq!(starts(&results[3]), ["other"]);
    image::assert_clean(&table.used[0].bytes);
}

#[test]
fn a_short_name_next_to_a_long_one_leads_to_nothing() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("a long name.text"));
    table
        .job(look_up("ALONGN~1.TEX"))
        .job(remove("alongn~1.tex", FILE));
    // The library would find the other file, and could not make this one.
    table
        .job(make("ALONGN~1.TEX"))
        .job(make_folder("alongn~1.tex"));
    table.job(rename("a long name.text", "ALONGN~1.TEX"));
    table.job(list(""));
    let results = table.run();
    assert!(results[0].is_ok());
    assert_eq!(values(&results[1]), Err(Error::NotFound));
    assert_eq!(values(&results[2]), Err(Error::NotFound));
    for result in &results[3..6] {
        assert_eq!(values(result), Err(DISK_FAILED));
    }
    assert_eq!(listed(&results[6]), ["a long name.text"]);
}

#[test]
fn a_file_with_only_a_short_name_has_that() {
    let bytes = image::make(FAT16);
    let bytes = image::with_file(b"content", |file| {
        image::with_file(&bytes, |path| {
            let (text, has_worked) = image::run("mcopy", &["-i", path, file, "::SHORT.TXT"]);
            assert!(has_worked, "{text}");
            std::fs::read(path).unwrap()
        })
    });
    let sectors = bytes.len() as u64 / 512;
    let mut table = Table::new(super::paper::Stick::new(bytes, 512, 0..sectors));
    table.job(list("")).job(read("short.txt", 0, 100));
    table.job(rename("Short.txt", "short.TXT")).job(list(""));
    table.job(remove("SHORT.TXT", FILE)).job(list(""));
    let results = table.run();
    assert_eq!(listed(&results[0]), ["SHORT.TXT"]);
    assert_eq!(results[1].as_ref().unwrap().1, b"content");
    assert_eq!(listed(&results[3]), ["short.TXT"]);
    assert!(listed(&results[5]).is_empty());
    image::assert_clean(&table.used[0].bytes);
}

#[test]
fn names_that_nobody_can_see_keep_a_folder() {
    // Half of an emoji, and a slash.
    for wrong in [
        [0xd83d, 0x41, 0x41, 0x41, 0x41],
        [0x41, 0x2f, 0x41, 0x41, 0x41],
    ] {
        let mut table = Table::new(image::plain(FAT16));
        table.job(make_folder("d")).job(make("d/12345 and more"));
        assert!(table.run().iter().all(Result::is_ok));
        change_name(&mut table.used[0].bytes, "12345", wrong);
        table.again();
        table.job(list("d")).job(remove("d", EntryKind::Folder));
        table.job(make_folder("e")).job(rename("e", "d"));
        table.job(rename("d", "f")).job(list(""));
        let results = table.run();
        assert!(listed(&results[0]).is_empty());
        assert_eq!(values(&results[1]), Err(NOT_EMPTY));
        assert_eq!(values(&results[3]), Err(NOT_EMPTY));
        assert_eq!(listed(&results[5]), ["e/", "f/"]);
    }
}

#[test]
fn the_case_of_a_name_can_change() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make_folder("Ordner")).job(make("Ordner/ä"));
    table.job(rename("ORDNER", "oRDNER")).job(list(""));
    table
        .job(rename("ordner/Ä", "ordner/Ä"))
        .job(list("ordner"));
    // Now both paths are the same.
    table
        .job(rename("ordner/ä", "oRDNER/Ä"))
        .job(look_up("ORDNER/ä"));
    let results = table.run();
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(listed(&results[3]), ["oRDNER/"]);
    assert_eq!(listed(&results[5]), ["Ä"]);
    assert_eq!(values(&results[7]).unwrap().1, Some("oRDNER/Ä"));
    image::assert_clean(&table.used[0].bytes);
}

#[test]
fn upper_case_follows_unicode() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("Maſse")).job(look_up("MASSE"));
    table.job(make("Straße")).job(look_up("strasse"));
    let results = table.run();
    assert_eq!(values(&results[1]).unwrap().1, Some("Maſse"));
    assert_eq!(values(&results[3]).unwrap().1, Some("Straße"));
}

#[test]
fn some_names_are_not_allowed() {
    let mut table = Table::new(image::plain(FAT16));
    let names = [
        "a\"", "a*", "a:", "<a", ">a", "a?", "a\\b", "a|", "a\x7f", "a.", "a ", "😀",
    ];
    for name in names {
        table.job(make(name)).job(make_folder(name));
        table.job(open(name, How::Read));
    }
    let long = "x".repeat(253);
    table.job(make(&long));
    let results = table.run();
    for part in results[..names.len() * 3].chunks(3) {
        assert_eq!(values(&part[0]), Err(Error::NotAllowed));
        assert_eq!(values(&part[1]), Err(Error::NotAllowed));
        assert_eq!(values(&part[2]), Err(Error::NotFound));
    }
    assert_eq!(values(results.last().unwrap()), Err(Error::NotAllowed));
    assert_eq!(table.used[0].count(0x2a), 0);

    table.again();
    let names = [
        "x".repeat(252),
        "ü".repeat(126),
        "\u{ffee}".repeat(84),
        "a+b,;=[c]".into(),
    ];
    for name in &names {
        table.job(make(name)).job(look_up(name));
    }
    let results = table.run();
    for (name, result) in names.iter().zip(results.iter().skip(1).step_by(2)) {
        assert_eq!(values(result).unwrap().1, Some(name.as_str()));
    }
    image::assert_clean(&table.used[0].bytes);
}

#[test]
fn a_file_at_one_path_is_not_kept_for_another() {
    let mut table = Table::new(image::plain(FAT16));
    table.job(make("a")).write("a", None, b"first");
    table.job(make("b")).write("b", None, b"second");
    table.job(read("a", 0, 9)).job(rename("b", "a"));
    table.job(read("a", 0, 9)).write("a", None, b"!");
    table.job(remove("a", FILE)).job(read("a", 0, 9));
    table.job(make("a")).job(read("a", 0, 9));
    table
        .write("a", None, b"new")
        .job(open("a", writing(Create::Never, true)));
    let results = table.run();
    assert_eq!(results[4].as_ref().unwrap().1, b"first");
    assert_eq!(results[6].as_ref().unwrap().1, b"second");
    assert_eq!(values(&results[7]), Ok(([1, 7, 0], None)));
    assert_eq!(values(&results[9]), Err(Error::NotFound));
    assert!(results[11].as_ref().unwrap().1.is_empty());
}
