//! Who waits for a stick, and who does not.

use protocol::Error;
use protocol::files::DISK_FAILED;

use crate::tree::Tree;
use crate::world::{
    ADMIT_TO, CLOSE, FOLDER, LIST, LOOK_UP, MAKE_FOLDER, MOVE_TO, OPEN, READ, REMOVE, RENAME,
    SET_FOLDER, SPACE, WRITE, Waiting, World,
};

fn numbers() -> Tree {
    Tree::default()
        .file("digits", b"0123456789")
        .folder("f")
        .file("f/x", b"x")
}

/// "**A request that needs the stick waits for it, and holds up nobody else.**"
#[test]
fn nobody_else_waits() {
    let world = World::with(numbers());
    let init = world.init();
    init.fill("/home/a", b"abc");
    init.make_folder("/home/f").unwrap();
    let slow = world.child(2, &init, "/", "/usb", 3);
    let other = world.child(3, &init, "/", "/home", 3);
    let (stream, _) = other.open("a", 3).unwrap();
    let waiting = slow.begin(LOOK_UP, &[slow.put(b"digits")]);
    for _ in 0..3 {
        // Every operation, by another program, and every one must be answered at once.
        assert_eq!(other.ask_now(READ, &[stream, 2]), Ok([2, 0, 0, 0]));
        assert_eq!(other.ask_now(MOVE_TO, &[stream, 0]), Ok([3, 0, 0, 0]));
        assert_eq!(
            other.ask_now(WRITE, &[stream, other.put(b"abc")]),
            Ok([3, 0, 0, 0])
        );
        assert_eq!(other.ask_now(MOVE_TO, &[stream, 0]), Ok([3, 0, 0, 0]));
        let [b, _] = [
            other.ask_now(OPEN, &[other.put(b"b"), 2 | 8]).unwrap()[0],
            0,
        ];
        assert_eq!(other.ask_now(CLOSE, &[b]), Ok([0; 4]));
        assert_eq!(
            other.ask_now(RENAME, &other.put_both("b", "f/b")),
            Ok([0; 4])
        );
        assert!(other.ask_now(LIST, &[other.put(b"f"), 0]).is_ok());
        assert_eq!(other.ask_now(REMOVE, &[other.put(b"f/b"), 1]), Ok([0; 4]));
        assert_eq!(other.ask_now(MAKE_FOLDER, &[other.put(b"g")]), Ok([0; 4]));
        assert_eq!(other.ask_now(REMOVE, &[other.put(b"g"), 2]), Ok([0; 4]));
        assert!(other.ask_now(LOOK_UP, &[other.put(b"/bin")]).is_ok());
        assert_eq!(
            other.ask_now(SET_FOLDER, &[other.put(b"/home")]),
            Ok([0; 4])
        );
        assert_eq!(other.ask_now(FOLDER, &[]), Ok([5, 0, 0, 0]));
        assert!(other.ask_now(SPACE, &[]).is_ok());
        let [top, current] = other.put_both("/home", "/home/f");
        assert_eq!(other.ask_now(ADMIT_TO, &[4, top, current, 1]), Ok([0; 4]));
        // A list of `/` only asks whether there is a stick, and that waits for no job.
        assert!(other.ask_now(LIST, &[other.put(b"/"), 0]).is_ok());
    }
    assert!(waiting.is_waiting());
    world.work();
    assert_eq!(waiting.result().unwrap().unwrap()[1], 10);
}

/// "All requests that need the stick form one queue. The next one begins when the one before has
/// been answered."
#[test]
fn one_after_the_other() {
    let world = World::with(numbers());
    let init = world.init();
    let programs: Vec<_> = (2..12)
        .map(|n| world.child(n, &init, "/", "/usb", 3))
        .collect();
    // The first programs come last.
    let waiting: Vec<_> = programs
        .iter()
        .rev()
        .map(|program| {
            // Each one renames the file that the one before has made.
            let number = program.number;
            let old = if number == 11 {
                "digits".into()
            } else {
                format!("name {}", number + 1)
            };
            program.begin(
                RENAME,
                &program.put_both(&old, &format!("F/../name {number}")),
            )
        })
        .collect();
    let mut done = 0;
    while done < waiting.len() {
        assert!(world.step());
        let answered = waiting
            .iter()
            .filter(|waiting| !waiting.is_waiting())
            .count();
        assert!((done..=done + 1).contains(&answered), "two at once");
        let order = waiting.iter().map(Waiting::is_waiting);
        assert!(order.is_sorted(), "not in their order");
        done = answered;
    }
    for waiting in &waiting {
        assert_eq!(waiting.result(), Some(Ok([0; 4])));
    }
    let tree = world.stick.get().tree();
    assert_eq!(tree.find("name 2").unwrap().bytes.unwrap(), b"0123456789");
}

/// "The server looks at […] the position of a stream and the bytes in the buffer only when the turn
/// of a request comes."
#[test]
fn positions_and_bytes_count_later() {
    let world = World::with(numbers());
    let init = world.init();
    let first = world.child(2, &init, "/", "/usb", 3);
    let second = world.child(3, &init, "/", "/usb", 3);
    let (stream, _) = init.open("/usb/digits", 3).unwrap();
    for program in [&first, &second] {
        assert_eq!(
            init.ask_now(crate::world::ADMIT, &[stream, program.number]),
            Ok([0; 4])
        );
    }
    // Both read from the same position, so the second one gets what follows.
    let reads = [
        first.begin(READ, &[stream, 4]),
        second.begin(READ, &[stream, 4]),
    ];
    let write = init.begin(WRITE, &[stream, init.put(b"later")]);
    init.put(b"LATER");
    world.work();
    assert_eq!(reads[0].result(), Some(Ok([4, 0, 0, 0])));
    assert_eq!(reads[1].result(), Some(Ok([4, 0, 0, 0])));
    assert_eq!(
        (first.get(4), second.get(4)),
        (b"0123".to_vec(), b"4567".to_vec())
    );
    assert_eq!(write.result(), Some(Ok([5, 0, 0, 0])));
    let bytes = world
        .stick
        .get()
        .tree()
        .find("digits")
        .unwrap()
        .bytes
        .unwrap();
    assert_eq!(bytes, b"01234567LATER");
}

/// "and the folders of the program": another program can change them only by `admit_to`, which
/// counts from the next request on. So a request keeps what it had when it began or when its turn
/// came, and never leads to a mixture.
#[test]
fn an_admission_during_a_request() {
    let world = World::with(numbers().folder("top").file("top/digits", b"other"));
    let init = world.init();
    let child = world.child(2, &init, "/usb", "/usb", 3);
    child.look_up("/digits").unwrap();
    let blocker = init.begin(LOOK_UP, &[init.put(b"/usb/digits")]);
    let waiting = child.begin(LOOK_UP, &[child.put(b"/digits")]);
    world.step();
    assert!(!blocker.is_waiting());
    assert!(waiting.is_waiting());
    init.admit_to(2, "/usb/top", "/usb/top", 1).unwrap();
    world.work();
    let size = waiting.result().unwrap().unwrap()[1];
    assert!(size == 10 || size == 5, "{size}");
    // From the next request on, it is certain.
    assert_eq!(child.look_up("/digits").unwrap()[1], 5);
    assert_eq!(child.open("/digits", 2), Err(Error::NotAllowed));
}

/// "At most 30 requests can wait. The next one gets `LimitReached`."
#[test]
fn thirty_requests_can_wait() {
    let world = World::with(numbers());
    let init = world.init();
    let programs: Vec<_> = (2..34)
        .map(|n| world.child(n, &init, "/", "/usb", 3))
        .collect();
    for round in 0..3 {
        let begin =
            |index: usize| programs[index].begin(LOOK_UP, &[programs[index].put(b"digits")]);
        let waiting: Vec<_> = (0..30).map(begin).collect();
        assert!(waiting.iter().all(Waiting::is_waiting), "round {round}");
        assert_eq!(begin(30).result(), Some(Err(Error::LimitReached)));
        assert_eq!(begin(31).result(), Some(Err(Error::LimitReached)));
        // All others are still served.
        assert!(init.ask_now(LOOK_UP, &[init.put(b"/home")]).is_ok());
        // One place is free again.
        while waiting[0].is_waiting() {
            assert!(world.step());
        }
        let late = begin(30);
        assert!(late.is_waiting());
        assert_eq!(begin(31).result(), Some(Err(Error::LimitReached)));
        world.work();
        for waiting in waiting.iter().chain([&late]) {
            assert_eq!(waiting.result().unwrap().unwrap()[1], 10);
        }
    }
}

/// "If the program ends, its request leaves the queue. A job that has begun goes on."
#[test]
fn programs_that_end() {
    for ended in 0..3 {
        let world = World::with(numbers());
        let init = world.init();
        let programs: Vec<_> = (2..5)
            .map(|n| world.child(n, &init, "/", "/usb", 3))
            .collect();
        let begin = |index: usize| {
            let name = format!("new {index}");
            programs[index].begin(MAKE_FOLDER, &[programs[index].put(name.as_bytes())])
        };
        let waiting: Vec<_> = (0..3).map(begin).collect();
        // Let the first one come to the job that changes something.
        while !matches!(
            world.stick.get().job().map(|job| job.request),
            Some(protocol::stick::Request::MakeFolder { .. })
        ) {
            assert!(world.step());
        }
        world.end(&programs[ended]);
        world.work();
        let tree = world.stick.get().tree();
        for (index, waiting) in waiting.iter().enumerate() {
            let is_there = tree.find(&format!("new {index}")).is_ok();
            // The job of the first one has begun already.
            assert_eq!(is_there, index != ended || index == 0, "{ended}: {index}");
            if index == ended {
                assert!(waiting.is_waiting());
            } else {
                assert_eq!(waiting.result(), Some(Ok([0; 4])));
            }
        }
        // Its place in the queue is free, and the next requests get their own answers.
        assert_eq!(init.look_up("/usb/digits").unwrap()[1], 10);
        assert_eq!(init.look_up("/usb/f/x").unwrap()[1], 1);
    }
}

/// Many programs end while they wait. The places must not run out.
#[test]
fn places_come_back() {
    let world = World::with(numbers());
    let init = world.init();
    for round in 0..10 {
        let numbers = 100 * (round + 1)..100 * (round + 1) + 30;
        let programs: Vec<_> = numbers
            .map(|n| world.child(n, &init, "/", "/usb", 3))
            .collect();
        let waiting: Vec<_> = programs
            .iter()
            .map(|program| program.begin(LOOK_UP, &[program.put(b"digits")]))
            .collect();
        assert!(waiting.iter().all(Waiting::is_waiting));
        for program in &programs {
            world.end(program);
        }
        world.work();
    }
    assert_eq!(init.look_up("/usb/digits").unwrap()[1], 10);
}

/// A program that is there has one request at a time. If another message of it comes all the same,
/// the first request is given up, and nothing gets the answer of something else.
#[test]
fn a_second_message_of_the_same_program() {
    let world = World::with(numbers());
    let init = world.init();
    let program = world.child(2, &init, "/", "/usb", 3);
    let first = program.begin(LOOK_UP, &[program.put(b"digits")]);
    assert!(first.is_waiting());
    let second = program.begin(LOOK_UP, &[program.put(b"f/x")]);
    world.work();
    assert_eq!(first.result(), Some(Err(Error::Gone)));
    assert_eq!(second.result().unwrap().unwrap()[1], 1);
    assert_eq!(program.look_up("digits").unwrap()[1], 10);
}

/// A signal can come without an event, and nobody counts them.
#[test]
fn signals_without_a_reason() {
    let world = World::with(numbers());
    let init = world.init();
    world.signal();
    let waiting = init.begin(LOOK_UP, &[init.put(b"/usb/digits")]);
    for _ in 0..5 {
        world.signal();
        assert!(waiting.is_waiting());
    }
    world.work();
    assert_eq!(waiting.result().unwrap().unwrap()[1], 10);
    world.signal();
    assert_eq!(init.look_up("/usb/f/x").unwrap()[1], 1);
}

/// A job that fails belongs to one request only.
#[test]
fn a_failure_in_the_middle() {
    let world = World::with(numbers());
    let init = world.init();
    let programs: Vec<_> = (2..5)
        .map(|n| world.child(n, &init, "/", "/usb", 3))
        .collect();
    world.stick.get().fail(1, DISK_FAILED);
    let waiting: Vec<_> = programs
        .iter()
        .map(|program| program.begin(LOOK_UP, &[program.put(b"digits")]))
        .collect();
    world.work();
    let failed = waiting
        .iter()
        .filter(|waiting| waiting.result() == Some(Err(DISK_FAILED)));
    assert_eq!(failed.count(), 1);
    assert!(waiting.iter().all(|waiting| !waiting.is_waiting()));
}
