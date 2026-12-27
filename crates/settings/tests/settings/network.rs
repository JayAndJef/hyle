//! `network`, which belongs to no program.

use settings::uses_network;

use super::*;

/// Checks the value, and which lines have which mistakes. All else stays as it is built in.
fn check(file: &str, expected: bool, mistakes: &[(u32, Reason)]) {
    assert_eq!(uses_network(file.as_bytes()), expected, "{file}");
    let (programs, found) = read_system(file.as_bytes());
    assert_eq!((programs, &found[..]), (table(), mistakes), "{file}");
}

#[test]
fn only_no_switches_it_off() {
    check("", true, &[]);
    check("# network = no", true, &[]);
    check("network = yes", true, &[]);
    check("network = no", false, &[]);
    check("  network=\"no\" \r\n", false, &[]);
    // The last one counts, as for every setting.
    check("network = no\nnetwork = yes", true, &[]);
    check("network = yes\nnetwork = no", false, &[]);
}

#[test]
fn a_mistake_changes_nothing() {
    for value in ["", "No", "NO", "off", "0", "false", "no no", "none"] {
        let wrong = [(1, Reason::WrongValue)];
        check(&format!("network = {value}"), true, &wrong);
        let wrong = [(2, Reason::WrongValue)];
        check(&format!("network = no\nnetwork = {value}"), false, &wrong);
    }
    check("network", true, &[(1, Reason::NoSetting)]);
    check("network.time = 3", true, &[(1, Reason::UnknownName)]);
    check("networks = no", true, &[(1, Reason::UnknownName)]);
}

#[test]
fn a_file_that_is_ignored_says_nothing() {
    let long = format!("network = no\n{}", "\n".repeat(settings::MAX_FILE));
    check(&long, true, &[(0, Reason::FileTooLong)]);
}
