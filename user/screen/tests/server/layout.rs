//! Which screens the server can use, and the words of its start page.

use screen::{Ignored, Settings, Unusable};

use super::*;

/// A screen with this many pixels of 32 bits.
fn screen(width: u32, height: u32) -> Screen {
    Screen {
        width,
        height,
        row_size: width * 4,
        ..EXAMPLE
    }
}

/// Returns the size of the characters, and how many fit.
fn grid(screen: Screen, wanted: Option<FontSize>) -> (FontSize, u64, u64) {
    let layout = Layout::new(screen, wanted).unwrap();
    (layout.font(), layout.size().columns, layout.size().rows)
}

#[test]
fn it_chooses_the_largest_font_with_100_columns() {
    // The examples of the page.
    assert_eq!(grid(screen(1_280, 800), None), (FontSize::Middle, 106, 33));
    assert_eq!(grid(screen(1_920, 1_080), None), (FontSize::Large, 120, 33));
    // From which width on a larger one is used.
    assert_eq!(grid(screen(1_600, 32), None), (FontSize::Large, 100, 1));
    assert_eq!(grid(screen(1_599, 32), None), (FontSize::Middle, 133, 1));
    assert_eq!(grid(screen(1_200, 24), None), (FontSize::Middle, 100, 1));
    assert_eq!(grid(screen(1_199, 24), None), (FontSize::Small, 149, 1));
    // Otherwise the smallest.
    assert_eq!(grid(screen(640, 480), None), (FontSize::Small, 80, 30));
    assert_eq!(grid(screen(8, 16), None), (FontSize::Small, 1, 1));
    // A font of which nothing fits does not count.
    assert_eq!(grid(screen(1_600, 31), None), (FontSize::Middle, 133, 1));
}

#[test]
fn somebody_can_choose_the_font() {
    let wanted = |size, screen| grid(screen, Some(size));
    let normal = screen(1_280, 800);
    assert_eq!(wanted(FontSize::Small, normal), (FontSize::Small, 160, 50));
    assert_eq!(wanted(FontSize::Large, normal), (FontSize::Large, 80, 25));
    // Unless not a single character fits. Then it is as without a wish.
    let flat = screen(1_280, 30);
    assert_eq!(wanted(FontSize::Large, flat), (FontSize::Middle, 106, 1));
}

#[test]
fn it_refuses_screens_that_it_cannot_use() {
    let refuse = |screen| Layout::new(screen, None).unwrap_err();
    for bits_per_pixel in [0, 1, 8, 15, 17, 30, 33, 40, 64, u32::MAX] {
        let screen = Screen {
            bits_per_pixel,
            ..EXAMPLE
        };
        assert_eq!(refuse(screen), Unusable::PixelSize, "{bits_per_pixel}");
    }
    for (shift, size) in [(32, 1), (25, 8), (0, 33), (255, 255)] {
        let red = Colour { shift, size };
        assert_eq!(refuse(Screen { red, ..EXAMPLE }), Unusable::Colours);
        assert_eq!(
            refuse(Screen {
                blue: red,
                ..EXAMPLE
            }),
            Unusable::Colours
        );
        let screen = Screen {
            green: red,
            ..EXAMPLE
        };
        assert_eq!(refuse(screen), Unusable::Colours);
    }
    let screen_with = |row_size, height| Screen {
        row_size,
        height,
        ..EXAMPLE
    };
    assert_eq!(refuse(screen_with(5_119, 800)), Unusable::RowSize);
    // 60 MiB are 8,192 × 7,680 bytes.
    assert!(Layout::new(screen_with(8_192, 7_680), None).is_ok());
    assert_eq!(refuse(screen_with(8_192, 7_681)), Unusable::TooLarge);
    assert_eq!(refuse(screen_with(u32::MAX, u32::MAX)), Unusable::TooLarge);
    assert_eq!(refuse(screen(7, 800)), Unusable::TooSmall);
    assert_eq!(refuse(screen(1_280, 15)), Unusable::TooSmall);
    for address in [u64::MAX, 1 << 47, (1 << 47) - 4096] {
        let screen = Screen { address, ..EXAMPLE };
        assert_eq!(refuse(screen), Unusable::Address, "{address:#x}");
    }
    // Every reason has a text of its own.
    let reasons = [
        Unusable::PixelSize,
        Unusable::Colours,
        Unusable::RowSize,
        Unusable::TooLarge,
        Unusable::TooSmall,
        Unusable::Address,
    ];
    let texts: std::collections::BTreeSet<_> = reasons.map(|reason| reason.to_string()).into();
    assert_eq!(texts.len(), 6);
}

/// The server maps exactly the Pages in which the screen lies.
#[test]
fn it_uses_whole_pages() {
    let range = |screen| {
        let range = Layout::new(screen, None).unwrap().range();
        (range.address().get(), range.pages())
    };
    assert_eq!(range(EXAMPLE), (0x8000_0000, 1_000));
    let moved = Screen {
        address: 0x8000_0010,
        ..EXAMPLE
    };
    assert_eq!(range(moved), (0x8000_0000, 1_001));
    assert_eq!(range(TINY), (0x8000_0000, 7));
}

/// Reads settings, and returns what the log would say.
fn read<'a>(words: &[&'a str]) -> (Settings, Vec<Ignored<'a>>) {
    let mut ignored = Vec::new();
    let settings = Settings::read(words.iter().copied(), |word| ignored.push(word));
    (settings, ignored)
}

#[test]
fn it_reads_its_settings() {
    let words = EXAMPLE.words().map(|word| word.to_string());
    let word = format!("screen={}", words.join(","));
    let expected = Settings {
        screen: Some(EXAMPLE),
        font: Some(FontSize::Middle),
        ..Settings::default()
    };
    assert_eq!(read(&["screen", &word, "font=24"]), (expected, vec![]));
    assert_eq!(read(&["screen", "font=24", &word]), (expected, vec![]));
    // Word 0 is the name of the server, whatever it says.
    assert_eq!(read(&["font=24"]), (Settings::default(), vec![]));
    assert_eq!(read(&[]), (Settings::default(), vec![]));
    for (word, size) in [("font=16", FontSize::Small), ("font=32", FontSize::Large)] {
        assert_eq!(read(&["screen", word]).0.font, Some(size));
    }
    assert_eq!(read(&["screen"]).0.colours, Colours::Dark);
    for (word, colours) in [
        ("colours=light", Colours::Light),
        ("colours=dark", Colours::Dark),
    ] {
        let expected = Settings {
            colours,
            ..Settings::default()
        };
        assert_eq!(read(&["screen", word]), (expected, vec![]));
    }
}

#[test]
fn it_ignores_settings_that_make_no_sense() {
    for word in [
        "font=",
        "font=0",
        "font=15",
        "font=12x24",
        "font=-16",
        "colours=",
        "colours=Light",
        "colours=black",
        "screen=",
        "screen=1,2,3",
        "screen=0,0,0,0",
        "screen=1,2,3,4,5",
        "screen=a,b,c,d",
        "screen=2147483648,3435973837888,137438958592,99999999999999999999",
    ] {
        let expected = (Settings::default(), vec![Ignored::Senseless(word)]);
        assert_eq!(read(&["screen", word]), expected);
    }
    for word in ["", "font", "Font=16", "colour=7", "=16"] {
        let expected = (Settings::default(), vec![Ignored::Unknown(word)]);
        assert_eq!(read(&["screen", word]), expected);
    }
    // It keeps the value that made sense.
    let (settings, ignored) = read(&["screen", "font=32", "font=x"]);
    assert_eq!(settings.font, Some(FontSize::Large));
    assert_eq!(ignored, [Ignored::Senseless("font=x")]);
    assert_eq!(ignored[0].to_string(), "the value makes no sense: font=x");
    let (settings, _) = read(&["screen", "colours=light", "colours=x"]);
    assert_eq!(settings.colours, Colours::Light);
}

/// `init` passes on the names and the heights from the file of the user.
#[test]
fn it_knows_all_choices_of_the_settings() {
    let names = settings::Colours::ALL.map(settings::Colours::name);
    assert_eq!(names, Colours::ALL.map(Colours::name));
    let heights = settings::Font::ALL.into_iter();
    let mut heights: Vec<_> = heights.filter_map(settings::Font::height).collect();
    heights.reverse();
    assert_eq!(heights, FontSize::ALL.map(FontSize::height));
}
