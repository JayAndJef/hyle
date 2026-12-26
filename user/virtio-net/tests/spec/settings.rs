//! The words of the start page.

use virtio_net::{Mistake, Settings};

fn read(words: &[&str]) -> (Settings, usize) {
    let mut mistakes = 0;
    let settings = Settings::read(words.iter().copied(), |_| mistakes += 1);
    (settings, mistakes)
}

const BUILT_IN: Settings = Settings {
    interrupt: 137,
    reset: false,
    limited: false,
};

#[test]
fn what_is_built_in() {
    assert_eq!(read(&[]), (BUILT_IN, 0));
    assert_eq!(Settings::default(), BUILT_IN);
}

#[test]
fn numbers_of_interrupts() {
    for number in 0..=1_000_u64 {
        let (settings, mistakes) = read(&[&format!("interrupt={number}")]);
        let is_right = (128..=175).contains(&number);
        assert_eq!(settings.interrupt, if is_right { number } else { 137 });
        assert_eq!(mistakes, usize::from(!is_right));
    }
    for wrong in [
        "",
        "-137",
        "137 ",
        " 137",
        "x",
        "18446744073709551744",
        "129.0",
    ] {
        assert_eq!(
            read(&[&format!("interrupt={wrong}")]),
            (BUILT_IN, 1),
            "{wrong}"
        );
    }
}

#[test]
fn yes_and_no() {
    let yes = Settings {
        reset: true,
        ..BUILT_IN
    };
    assert_eq!(read(&["reset=yes"]), (yes, 0));
    assert_eq!(read(&["reset=no"]), (BUILT_IN, 0));
    let yes = Settings {
        limited: true,
        ..BUILT_IN
    };
    assert_eq!(read(&["limited=yes"]), (yes, 0));
    assert_eq!(read(&["limited=no"]), (BUILT_IN, 0));
    for wrong in ["", "YES", "1", "yes ", "y", "true", "yesno"] {
        assert_eq!(read(&[&format!("reset={wrong}")]), (BUILT_IN, 1), "{wrong}");
        assert_eq!(
            read(&[&format!("limited={wrong}")]),
            (BUILT_IN, 1),
            "{wrong}"
        );
    }
}

#[test]
fn a_mistake_does_not_change_the_others() {
    let words = [
        "limited=yes",
        "colour=red",
        "interrupt=127",
        "reset",
        "interrupt=175",
        "=yes",
    ];
    let mut mistakes = Vec::new();
    let settings = Settings::read(words, |mistake| mistakes.push(mistake));
    let expected = Settings {
        interrupt: 175,
        reset: false,
        limited: true,
    };
    assert_eq!(settings, expected);
    assert_eq!(mistakes.len(), 4);
    assert_eq!(mistakes[0], Mistake::Unknown("colour=red"));
    assert_eq!(mistakes[1], Mistake::WrongValue("interrupt=127"));
}
