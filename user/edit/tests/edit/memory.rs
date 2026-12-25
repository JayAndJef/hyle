//! Texts of 16 MiB: how long a key takes, and what happens without enough memory.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr;
use std::time::{Duration, Instant};

use edit::editor::MAX_SIZE;
use edit::session::{Saved, Session};
use edit::text::Text;
use edit::view::View;
use proptest::prelude::*;
use protocol::terminal::Size;

use crate::world::{VERSION, ctrl, keys};

/// Memory that a test can limit. Each test runs in a Thread of its own.
struct Limited;

thread_local! {
    /// How many bytes this Thread uses. Memory from another Thread can make it negative.
    static USED: Cell<isize> = const { Cell::new(0) };
    /// The most bytes that it can use.
    static LIMIT: Cell<isize> = const { Cell::new(isize::MAX) };
}

impl Limited {
    /// Counts a block, or returns `false` if the Thread cannot have it.
    fn take(layout: Layout) -> bool {
        let used = USED.get() + layout.size().cast_signed();
        let fits = used <= LIMIT.get();
        if fits {
            USED.set(used);
        }
        fits
    }
}

// SAFETY: it passes everything on to `System`, or returns null, which stands for no memory.
unsafe impl GlobalAlloc for Limited {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !Self::take(layout) {
            return ptr::null_mut();
        }
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    // Each computer on paper has 32 MB of zeros. The system has them without writing them.
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !Self::take(layout) {
            return ptr::null_mut();
        }
        // SAFETY: the caller keeps the rules of `alloc_zeroed`, which are those of `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        USED.set(USED.get() - layout.size().cast_signed());
        // SAFETY: the block comes from one of the two above, and so from `System`.
        unsafe { System.dealloc(block, layout) };
    }
}

#[global_allocator]
static MEMORY: Limited = Limited;

/// Runs something that can use only so many bytes more than are used now. Rust ends the whole
/// test if anything but the text needs more.
fn with_limit<T>(bytes: usize, run: impl FnOnce() -> T) -> T {
    LIMIT.set(USED.get() + bytes.cast_signed());
    let result = run();
    LIMIT.set(isize::MAX);
    result
}

const SIZE: Size = Size {
    columns: 106,
    rows: 33,
};

/// Returns all of the text.
fn all_of(session: &Session) -> String {
    let text = session.editor().text();
    text.parts(0..text.size()).collect()
}

/// Presses keys, and draws after each.
fn press(session: &mut Session, view: &mut View, text: &str) -> String {
    let mut out = String::new();
    for key in keys(text) {
        assert_eq!(session.key(key), None);
        out.clear();
        view.show(&session.picture(), &mut out);
    }
    out
}

/// Every key takes the same short time at the end of a large text, and in one line of 16 MiB.
#[test]
fn a_key_is_quick_in_every_text() {
    let short = "a line of text\n";
    let texts = [
        short.repeat((MAX_SIZE - 100) / short.len()),
        "0123456789\tabcdef ".repeat((MAX_SIZE - 100) / 18),
        "\n".repeat(MAX_SIZE - 100),
        "\t".repeat(MAX_SIZE - 100),
    ];
    for text in texts {
        let mut session = Session::new(Text::new(&text).unwrap(), None, Some(VERSION), SIZE);
        let mut view = View::begin(SIZE, &mut String::new());
        press(&mut session, &mut view, "<^end>");
        let pressed = "ab c<back><left><del>x<up><down><home><end><pageup><pagedown>\n^z^y^z";
        let count = u32::try_from(keys(pressed).len()).unwrap() * 10;
        let start = Instant::now();
        for _ in 0..10 {
            press(&mut session, &mut view, pressed);
        }
        let each = start.elapsed() / count;
        // It is about 0.1 ms with short lines, and up to 1 ms in one line of 16 MiB. The rest is
        // for a busy computer.
        assert!(each < Duration::from_millis(5), "{each:?} for each key");
    }
}

/// Everything that needs much memory at once, with what the shell gives a program.
#[test]
fn a_line_of_16_mib_can_be_cut_and_put_in_again() {
    let text = "0123456789abcde ".repeat(MAX_SIZE / 16 - 1);
    let mut session = Session::new(Text::new(&text).unwrap(), None, Some(VERSION), SIZE);
    // The text itself is there already.
    with_limit((64 << 20) - text.len() - (4 << 20), || {
        let mut view = View::begin(SIZE, &mut String::new());
        for round in 0..5 {
            press(&mut session, &mut view, "^k");
            assert_eq!(session.editor().text().size(), 0);
            press(&mut session, &mut view, "^u");
            assert_eq!(session.editor().text().size(), text.len());
            // Another line each time, so that nothing can be shared.
            press(&mut session, &mut view, "<home>x<back>");
            let out = press(&mut session, &mut view, "^u");
            assert!(out.contains("at most 16 MiB"), "{round}: {out}");
        }
        press(&mut session, &mut view, "^z");
    });
    assert!(all_of(&session).ends_with(&text));
    press(
        &mut session,
        &mut View::begin(SIZE, &mut String::new()),
        "^y",
    );
    assert!(all_of(&session) == text);
}

/// If there is not enough memory for a copy, a message appears, and the text stays.
#[test]
fn without_enough_memory_the_text_stays() {
    let text = "a line\n".repeat(1_000_000) + &"x".repeat(5_000_000);
    let mut session = Session::new(Text::new(&text).unwrap(), None, Some(VERSION), SIZE);
    let mut view = View::begin(SIZE, &mut String::new());
    press(&mut session, &mut view, "^k<^end>");
    with_limit(4 << 20, || {
        let out = press(&mut session, &mut view, "^k");
        assert!(out.contains("There is not enough memory"), "{out}");
        // The old line is still there. Everything small still works.
        press(&mut session, &mut view, "\n^uyes<^home>^f");
        press(&mut session, &mut view, "yes\n<esc>");
    });
    let expected = format!("{}\na line\nyes", &text[7..]);
    assert!(all_of(&session) == expected);
    assert_eq!(session.editor().cursor(), expected.len() - 3);
}

/// Presses a key with each amount of memory from none to enough. If it fails, nothing has
/// happened, and the same key works as soon as there is enough.
#[test]
fn a_key_that_fails_works_later() {
    // Keys before, the key that is tried, keys behind it that show what is in the cut lines, and
    // whether the key needs new memory. Taking back a cut only moves the old pieces.
    let cases = [
        ("^k", "^k", "<^end>^u", true),
        ("<down>", "^k", "^u^u", true),
        ("^k", "^u", "^u", true),
        ("<^end>^k", "x", "^z", true),
        ("<right>yz", "^z", "^y", true),
        ("^k^k", "^z", "^y", false),
        ("^k^u<down>^k", "^z", "^z^y^y", false),
        ("^k^k^z", "^y", "^z", true),
        ("^k^k^z^z", "^y", "^y^z^z", true),
    ];
    let text = format!("x\n{}\n{}\nend", "ab".repeat(20_000), "c".repeat(30_000));
    for (before, tried, behind, needs_memory) in cases {
        let start = || {
            let mut session = Session::new(Text::new(&text).unwrap(), None, Some(VERSION), SIZE);
            for key in keys(before) {
                session.key(key);
            }
            session
        };
        let mut whole = start();
        for key in keys(tried).into_iter().chain(keys(behind)) {
            whole.key(key);
        }
        let mut has_failed = false;
        for limit in (0..200_000).step_by(1_000) {
            let mut session = start();
            let old = all_of(&session);
            let cursor = session.editor().cursor();
            let tried = keys(tried)[0];
            with_limit((1 << 20) + limit, || session.key(tried));
            if all_of(&session) == old {
                has_failed = true;
                assert_eq!(session.editor().cursor(), cursor);
                session.key(tried);
            }
            for key in keys(behind) {
                session.key(key);
            }
            assert!(
                all_of(&session) == all_of(&whole),
                "{before}{tried:?} {limit}"
            );
            assert_eq!(session.editor().cursor(), whole.editor().cursor());
        }
        assert_eq!(has_failed, needs_memory, "{before}{tried}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(150))]

    /// With nearly no memory, each key does what it should, or nothing with a message. The
    /// program never ends, and whatever it forgets, what is left can still be taken back.
    #[test]
    fn keys_do_everything_or_nothing(
        limit in 0_isize..60_000,
        steps in prop::collection::vec(
            prop::sample::select(vec![
                "x", "x y", "<back>", "<del>", "^k", "^k", "^u", "^u", "^u", "<up>", "<down>",
                "<right>", "<home>", "<^end>", "\n", "^s",
            ]),
            1..120,
        ),
    ) {
        let text = format!("{}\nb\n{}", "a".repeat(9_000), "c".repeat(3_000));
        let new = || Session::new(Text::new(&text).unwrap(), Some("a".into()), Some(VERSION), SIZE);
        let mut session = new();
        // It has all memory that it wants.
        let mut other = new();
        // The editor keeps 1 MiB free.
        let mut rest = (1 << 20) + limit;
        let mut saved = text.clone();
        let mut states = vec![text.clone()];
        for step in steps {
            for key in keys(step) {
                let before = USED.get();
                let (order, picture) = with_limit(rest.unsigned_abs(), || {
                    (session.key(key), session.picture())
                });
                let last = picture.cells[106 * 32..].iter().map(|cell| cell.character);
                let last: String = last.collect();
                drop(picture);
                rest -= USED.get() - before;
                if order.is_some() {
                    session.saved(Saved::Done(VERSION));
                    saved = all_of(&session);
                    // The next letter is a change of its own then.
                    other.key(key);
                    other.saved(Saved::Done(VERSION));
                } else if !last.starts_with("There is not enough memory") {
                    other.key(key);
                    states.push(all_of(&other));
                }
                prop_assert!(all_of(&session) == all_of(&other), "after {key:?}");
                prop_assert_eq!(session.editor().cursor(), other.editor().cursor());
            }
        }
        // Every state on the way back was there before, in the same order.
        let end = all_of(&session);
        let mut now = end.clone();
        let mut count = 0;
        loop {
            prop_assert!(session.editor().is_changed() || now == saved);
            session.key(ctrl('z'));
            let next = all_of(&session);
            if next == now {
                break;
            }
            count += 1;
            while states.pop_if(|state| *state != next).is_some() {}
            prop_assert!(!states.is_empty(), "this state is new");
            now = next;
        }
        for _ in 0..count {
            session.key(ctrl('y'));
        }
        prop_assert!(all_of(&session) == end);
    }
}
