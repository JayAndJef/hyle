//! The rules under "The format", which hold for both files.

use settings::{Layout, Mistake};

use super::*;

/// Returns the prompt of a file without mistakes.
fn prompt(file: &str) -> &str {
    let (user, mistakes) = read_user(file.as_bytes());
    assert_eq!(mistakes, [], "{file:?}");
    user.prompt
}

/// The block at the start of the page.
#[test]
fn the_format_of_the_page() {
    let file = "# The keyboard on my desk\nkeyboard = de\nprompt = \"> \"\n";
    let (user, mistakes) = read_user(file.as_bytes());
    let expected = User {
        layout: Layout::De,
        prompt: "> ",
        ..User::default()
    };
    assert_eq!((user, mistakes), (expected, vec![]));
}

#[test]
fn spaces_around_the_name_and_the_value_do_not_count() {
    for file in [
        "prompt=a b",
        "prompt = a b",
        "   prompt   =   a b   ",
        "prompt =a b \n",
    ] {
        assert_eq!(prompt(file), "a b", "{file:?}");
    }
    // Only spaces are spaces.
    assert_eq!(prompt("prompt = \ta\t"), "\ta\t");
    assert_eq!(prompt("prompt = \u{a0}a"), "\u{a0}a");
    let (_, mistakes) = read_user(b"prompt\t= a\n\tprompt = a\n\t");
    let wrong = [1, 2, 3].map(|line| (line, Reason::NoSetting));
    assert_eq!(mistakes, wrong);
}

#[test]
fn comments_and_empty_lines_do_nothing() {
    let nothing = "\n   \n#\n# keyboard = de\n   # nonsense\n#=\n\r\n";
    let (user, mistakes) = read_user(nothing.as_bytes());
    assert_eq!((user, mistakes), (User::default(), vec![]));
    assert_eq!(read_user(b""), (User::default(), vec![]));
    // Only at the start of a line.
    assert_eq!(prompt("prompt = a # b"), "a # b");
    assert_eq!(prompt("prompt = #"), "#");
}

#[test]
fn a_name_has_1_to_48_characters() {
    let reason = |name: &str| {
        let file = format!("{name} = 1");
        let (user, mistakes) = read_user(file.as_bytes());
        assert_eq!(user, User::default());
        let (programs, same) = read_system(file.as_bytes());
        assert_eq!((programs, &same), (table(), &mistakes));
        assert_eq!(mistakes.len(), 1, "{name:?}");
        mistakes[0]
    };
    // These could be names, but nobody knows them.
    let long = "a".repeat(48);
    for name in ["a", "z", "0", "9", "-", ".", "/", "a-b.c/9", &long] {
        assert_eq!(reason(name), (1, Reason::UnknownName), "{name:?}");
    }
    let too_long = "a".repeat(49);
    for name in [
        "", "A", "Prompt", "a b", "a_b", "é", "a\"", "\"a\"", "a:", "a#", "\0", &too_long,
    ] {
        assert_eq!(reason(name), (1, Reason::NoSetting), "{name:?}");
    }
}

#[test]
fn a_line_without_an_equals_sign_is_no_setting() {
    let (user, mistakes) = read_user(b"keyboard\nkeyboard de\nkeyboard: de\n\"\n");
    assert_eq!(user, User::default());
    assert_eq!(mistakes, [1, 2, 3, 4].map(|line| (line, Reason::NoSetting)));
}

#[test]
fn a_value_goes_to_the_end_of_its_line() {
    assert_eq!(prompt("prompt = a = b=c"), "a = b=c");
    assert_eq!(prompt("prompt = ="), "=");
    assert_eq!(prompt("prompt = é λ 😀"), "é λ 😀");
}

#[test]
fn quotes_around_a_value_are_removed() {
    for (value, expected) in [
        ("\"> \"", "> "),
        ("  \"  a  \"  ", "  a  "),
        ("\"\"", ""),
        ("", ""),
        ("\"\"\"", "\""),
        ("\"a\"b\"", "a\"b"),
        ("\"\"a\"\"", "\"a\""),
        // Not at both ends.
        ("\"a", "\"a"),
        ("a\"", "a\""),
        ("a \"b\" c", "a \"b\" c"),
        // A single one is this character.
        ("\"", "\""),
        ("  \"  ", "\""),
    ] {
        let file = format!("prompt = {value}\n");
        assert_eq!(prompt(&file), expected, "{value:?}");
    }
    // For every setting.
    let (user, mistakes) = read_user(b"keyboard = \"de\"\n");
    assert_eq!((user.layout, mistakes), (Layout::De, vec![]));
    let (_, mistakes) = read_user(b"keyboard = \" de\"\n");
    assert_eq!(mistakes, [(1, Reason::WrongValue)]);
    let (programs, mistakes) = read_system(b"files.priority = \"51\"\nfiles.memory = \"1/6\"");
    assert_eq!(program(&programs, "files").priority, 51);
    assert_eq!(mistakes, []);
}

#[test]
fn a_13_before_the_end_of_a_line_is_ignored() {
    let (user, mistakes) = read_user(b"keyboard = de\r\n\r\nprompt = \"> \"\r\n# a\r");
    assert_eq!((user.layout, user.prompt), (Layout::De, "> "));
    assert_eq!(mistakes, []);
    // Also behind spaces, and only one.
    assert_eq!(prompt("prompt = a  \r\n"), "a");
    assert_eq!(prompt("prompt = a\r\r\n"), "a\r");
    // Elsewhere it is an ordinary character.
    assert_eq!(prompt("prompt = a\rb\n"), "a\rb");
}

#[test]
fn a_line_has_at_most_1024_bytes() {
    let start = "keyboard = de";
    let line = |length| format!("{start}{}", " ".repeat(length - start.len()));
    for end in ["", "\n", "\r\n"] {
        let file = format!("{}{end}", line(1_024));
        let (user, mistakes) = read_user(file.as_bytes());
        assert_eq!((user.layout, mistakes), (Layout::De, vec![]));
        let file = format!("{}{end}", line(1_025));
        let (user, mistakes) = read_user(file.as_bytes());
        assert_eq!(user, User::default());
        assert_eq!(mistakes, [(1, Reason::LineTooLong)]);
    }
    // Bytes count, and not characters. A comment is a line too.
    let comment = |count| format!("#{}\nkeyboard = de", "é".repeat(count));
    let (_, mistakes) = read_user(comment(511).as_bytes());
    assert_eq!(mistakes, []);
    let file = comment(512);
    let (user, mistakes) = read_user(file.as_bytes());
    assert_eq!(user.layout, Layout::De);
    assert_eq!(mistakes, [(1, Reason::LineTooLong)]);
}

#[test]
fn a_file_has_at_most_65536_bytes() {
    let start = "keyboard = de\nfiles.priority = 51\n";
    let file = |length| format!("{start}{}", "\n".repeat(length - start.len()));
    let (user, _) = settings_of(&file(65_536));
    assert_eq!(user, Layout::De);
    let long = file(65_537);
    let (user, mistakes) = read_user(long.as_bytes());
    assert_eq!(user, User::default());
    assert_eq!(mistakes, [(0, Reason::FileTooLong)]);
    let (programs, mistakes) = read_system(long.as_bytes());
    assert_eq!(programs, table());
    assert_eq!(mistakes, [(0, Reason::FileTooLong)]);
}

/// Returns the layout, and the priority of `files`.
fn settings_of(file: &str) -> (Layout, u64) {
    let (programs, _) = read_system(file.as_bytes());
    let priority = program(&programs, "files").priority;
    (read_user(file.as_bytes()).0.layout, priority)
}

#[test]
fn a_file_that_is_not_utf_8_is_ignored() {
    for wrong in [&b"\xff"[..], b"# \xc3\n", b"\xed\xa0\x80", b"\xc0\x80"] {
        let file = [b"keyboard = de\nfiles.priority = 51\n", wrong].concat();
        let (user, mistakes) = read_user(&file);
        assert_eq!(user, User::default());
        assert_eq!(mistakes, [(0, Reason::NotUtf8)]);
        let (programs, mistakes) = read_system(&file);
        assert_eq!(programs, table());
        assert_eq!(mistakes, [(0, Reason::NotUtf8)]);
    }
}

#[test]
fn the_last_right_value_counts() {
    let (user, mistakes) = read_user(b"keyboard = de\nkeyboard = fr\nkeyboard = xx\n");
    assert_eq!(user.layout, Layout::Fr);
    assert_eq!(mistakes, [(3, Reason::WrongValue)]);
    let (programs, mistakes) =
        read_system(b"files.priority = 51\nfiles.priority = 50\nfiles.priority = 99");
    assert_eq!(program(&programs, "files").priority, 50);
    assert_eq!(mistakes, [(3, Reason::WrongValue)]);
}

#[test]
fn every_mistake_has_its_text() {
    let text = |line, reason| {
        let mistake = Mistake { line, reason };
        mistake.in_file("system.conf").to_string()
    };
    let reasons = [
        Reason::FileTooLong,
        Reason::NotUtf8,
        Reason::LineTooLong,
        Reason::NoSetting,
        Reason::UnknownName,
        Reason::WrongValue,
        Reason::TooManyShares,
        Reason::WrongOrder,
    ];
    let texts: std::collections::BTreeSet<_> = reasons.map(|reason| text(None, reason)).into();
    assert_eq!(texts.len(), reasons.len());
    assert_eq!(
        text(None, Reason::NotUtf8),
        "system.conf: the file is not UTF-8"
    );
    assert_eq!(
        text(Some(7), Reason::UnknownName),
        "system.conf, line 7: unknown name"
    );
}
