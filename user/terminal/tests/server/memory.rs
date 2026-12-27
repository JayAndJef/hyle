//! How much memory the server takes, whatever programs and persons send.
//!
//! An allocator counts the bytes that each Thread has at the moment. Every test runs in a Thread of
//! its own, with its server. The stand-in keeps each message too, so the tests here send few and
//! large ones.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use protocol::streams;
use protocol::terminal::{MAX_LINES_BACK, OUTPUT, Way};
use runtime::stand_in::StandIn;

use crate::common::{BUFFER, STOPS, UP, USUAL, World, key, number};

thread_local! {
    /// How many bytes this Thread has.
    static USED: Cell<isize> = const { Cell::new(0) };
}

/// Passes everything on to the system, and counts.
struct Counting;

/// Adds to the number of bytes. At the end of a Thread, nobody counts any more.
fn add(bytes: usize, sign: isize) {
    let bytes = isize::try_from(bytes).unwrap_or(isize::MAX);
    let _ = USED.try_with(|used| used.set(used.get().wrapping_add(sign * bytes)));
}

// SAFETY: every function passes its arguments on to `System` without a change, and returns what
// that returns. Counting touches only a `Cell` of this Thread, and allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        add(layout.size(), 1);
        // SAFETY: the caller promises the same as for this function.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        add(layout.size(), -1);
        // SAFETY: the memory comes from `System`, because every function here asks that one.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Returns how many bytes this Thread has now.
fn used() -> isize {
    USED.with(Cell::get)
}

/// How much a test may grow after its first rounds. That is enough for the messages that the
/// stand-in keeps, but far less than any of the floods.
const SLACK: isize = 256 << 10;

/// Columns and rows of the screen in these tests.
const SIZE: (u64, u64) = (120, 33);

/// Lets somebody send the same again and again. After a few rounds, no more memory may be needed.
#[track_caller]
fn check(flood: impl Fn(&World<'_>, u64)) {
    let root = StandIn::root();
    let world = World::new(&root, SIZE.0, SIZE.1);
    world.tool(31).buffer();
    world.shell().buffer();
    let start = used();
    (0..20).for_each(|round| flood(&world, round));
    let first = used();
    (20..120).for_each(|round| flood(&world, round));
    let last = used();
    assert!(
        last - first < SLACK,
        "{} bytes, then {}",
        first - start,
        last - start
    );
    // The largest thing that the server keeps is the text for scrolling back.
    let lines = MAX_LINES_BACK as u64 * SIZE.0 * size_of::<protocol::screen::Cell>() as u64;
    let most = isize::try_from(2 * lines).unwrap() + (1 << 20);
    assert!(first - start < most, "{} bytes", first - start);
}

/// Fills a whole buffer with a text.
fn full(text: &str) -> Vec<u8> {
    let count = usize::try_from(BUFFER).unwrap();
    text.bytes().cycle().take(count).collect()
}

/// "One that does not fit as a whole is left out." And nobody reads them.
#[test]
fn questions_to_the_terminal_do_not_fill_the_memory() {
    check(|world, _| {
        let tool = world.program(31);
        tool.set_mode(0);
        for code in ["\u{1b}[6n", "\u{1b}[5n", "\u{1b}[c", "\u{1b}[6n\u{1b}[c\n"] {
            tool.write(&full(code));
        }
    });
}

/// "The terminal keeps 4,096 keys that nobody has read, in all three ways together."
#[test]
fn keys_do_not_fill_the_memory() {
    for (mode, way) in [(USUAL, Way::Lines), (STOPS, Way::Lines), (USUAL, Way::Keys)] {
        check(|world, round| {
            if round == 0 {
                world.shell().set_mode(mode);
                world.shell().set_way(way).unwrap();
            }
            world.press(vec![UP; 2_000]);
            world.press(vec![key('漢'); 2_000]);
            world.enter(&"xyz\n".repeat(500));
        });
    }
}

/// "The last 1,000 lines that have left it at the top", with as many columns as there are.
#[test]
fn printed_text_does_not_fill_the_memory() {
    check(|world, _| world.program(31).write(&full("\u{1b}[31;42mxyz漢")));
    check(|world, _| world.program(31).write(&full("\n")));
    check(|world, _| {
        world
            .program(31)
            .write(&full("\u{1b}[99S\u{1b}[?1049h\u{1b}7\u{1b}[?1049l"))
    });
}

/// Codes that never end, or that have more numbers than there can be.
#[test]
fn codes_that_do_not_end_do_not_fill_the_memory() {
    for start in ["\u{1b}]0;", "\u{1b}P", "\u{1b}[", "\u{1b}_", "\u{1b}[?"] {
        check(|world, round| {
            if round == 0 {
                world.program(31).print(start);
            }
            world.program(31).write(&full("1;"));
        });
    }
}

/// "Each program can have 256 admissions waiting at one server."
#[test]
fn admissions_do_not_fill_the_memory() {
    let root = StandIn::root();
    let world = World::new(&root, SIZE.0, SIZE.1);
    let tool = world.tool(31);
    let let_in = |program| {
        let program = number(program);
        let stream = OUTPUT;
        let _ = tool.ask(streams::Request::Admit { stream, program });
    };
    let start = used();
    (1_000..11_000).for_each(let_in);
    let first = used() - start;
    (11_000..21_000).for_each(let_in);
    let second = used() - start - first;
    // Only the messages of the stand-in are left, and those are as many in both rounds. Their list
    // doubles its size from time to time.
    assert!(second <= 2 * first + SLACK, "{first} bytes, then {second}");
}
