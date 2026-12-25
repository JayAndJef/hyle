//! The table under "Settings of the user", and the example at the end of the page.

use settings::{Colours, Font, Layout};

use super::*;

/// Checks one setting: each right value changes only `field`, and each wrong one nothing.
fn check<T: PartialEq + std::fmt::Debug>(
    name: &str,
    field: for<'a> fn(&'a mut User<'_>) -> &'a mut T,
    right: impl IntoIterator<Item = (&'static str, T)>,
    wrong: &[&str],
) {
    for (value, expected) in right {
        let file = format!("{name} = {value}");
        let (user, mistakes) = read_user(file.as_bytes());
        let mut wanted = User::default();
        *field(&mut wanted) = expected;
        assert_eq!((user, mistakes), (wanted, vec![]), "{file}");
    }
    for value in wrong {
        let file = format!("{name} = {value}");
        let (user, mistakes) = read_user(file.as_bytes());
        assert_eq!(user, User::default(), "{file}");
        assert_eq!(mistakes, [(1, Reason::WrongValue)], "{file}");
    }
}

/// The table at the end of the page, word for word. `init` writes its own name first.
#[test]
fn the_example_of_the_page() {
    let file = "keyboard = de\nfont = huge\nprompt = \"> \"\n";
    let mut log = Vec::new();
    let user = settings::user(file.as_bytes(), |mistake| {
        log.push(format!("init: {}", mistake.in_file("/home/settings.conf")));
    });
    let expected = User {
        layout: Layout::De,
        font: Font::Auto,
        prompt: "> ",
        ..User::default()
    };
    assert_eq!(user, expected);
    assert_eq!(log, ["init: /home/settings.conf, line 2: wrong value"]);
}

#[test]
fn what_is_built_in() {
    let expected = User {
        layout: Layout::Us,
        font: Font::Auto,
        colours: Colours::Dark,
        time_zone: 0,
        prompt: "{folder}$ ",
    };
    assert_eq!(User::default(), expected);
    // Writing the last column of the table into the file changes nothing.
    let file = "keyboard = us\nfont = auto\ncolours = dark\ntime-zone = +00:00\n\
                prompt = \"{folder}$ \"\n";
    assert_eq!(read_user(file.as_bytes()), (expected, vec![]));
}

#[test]
fn keyboard() {
    let layouts = ["us", "uk", "de", "fr", "dvorak", "colemak"];
    check(
        "keyboard",
        |user| &mut user.layout,
        layouts.into_iter().zip(Layout::ALL),
        &["", "DE", "gb", "d", "dee", "de fr", "\"de"],
    );
}

#[test]
fn font() {
    let fonts = [
        ("auto", Font::Auto, None),
        ("8x16", Font::Small, Some(16)),
        ("12x24", Font::Middle, Some(24)),
        ("16x32", Font::Large, Some(32)),
    ];
    for (_, font, height) in fonts {
        assert_eq!(font.height(), height);
    }
    check(
        "font",
        |user| &mut user.font,
        fonts.map(|(value, font, _)| (value, font)),
        &["", "huge", "16", "8 x 16", "8×16", "8X16", "Auto"],
    );
}

#[test]
fn colours() {
    check(
        "colours",
        |user| &mut user.colours,
        [("dark", Colours::Dark), ("light", Colours::Light)],
        &["", "black", "Light", "dark light"],
    );
}

#[test]
fn time_zone() {
    check(
        "time-zone",
        |user| &mut user.time_zone,
        [
            ("-12:00", -720),
            ("-11:59", -719),
            ("-03:30", -210),
            ("-00:30", -30),
            ("-00:00", 0),
            ("+00:00", 0),
            ("+00:01", 1),
            ("+01:00", 60),
            ("+05:45", 345),
            ("+13:59", 839),
            ("+14:00", 840),
        ],
        &[
            "",
            "+",
            "0",
            "UTC",
            "+1",
            "1:00",
            "01:00",
            "+1:00",
            "+01:0",
            "+001:00",
            "+01:000",
            "+01:60",
            "+01-00",
            "+01:00:00",
            "+ 1:00",
            "++1:00",
            "+01:+1",
            "+0100",
            "-12:01",
            "+14:01",
            "+99:99",
            "-99:59",
            "+é:00",
            "é",
        ],
    );
}

#[test]
fn prompt() {
    let most = "é".repeat(50);
    let file = format!("prompt = {most}");
    let (user, mistakes) = read_user(file.as_bytes());
    assert_eq!((user.prompt, mistakes), (&*most, vec![]));
    // The quotes do not count, but everything between them does.
    let file = format!("prompt = \" {} \"", "a".repeat(98));
    assert_eq!(read_user(file.as_bytes()).0.prompt.len(), 100);
    for file in [
        format!("prompt = {most}a"),
        format!("prompt = \" {} \"", "a".repeat(99)),
    ] {
        let (user, mistakes) = read_user(file.as_bytes());
        assert_eq!(user, User::default());
        assert_eq!(mistakes, [(1, Reason::WrongValue)]);
    }
}

#[test]
fn nobody_knows_other_names() {
    for name in ["files.priority", "colors", "timezone", "prompt.1", "font/"] {
        let file = format!("{name} = 1");
        let (user, mistakes) = read_user(file.as_bytes());
        assert_eq!(user, User::default());
        assert_eq!(mistakes, [(1, Reason::UnknownName)], "{name}");
    }
}
