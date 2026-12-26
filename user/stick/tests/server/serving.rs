//! What the clients see, also if they misbehave.

use std::cell::RefCell;
use std::rc::Rc;

use abi::SlotName;
use protocol::files::{Create, DISK_FAILED, EntryKind, How};
use protocol::stick::{Answer, DATA, END, Outcome, Request, SECOND};
use protocol::usb_devices::{self as devices, Order, Task};
use protocol::{Argument, Error};

use super::image::{self, FAT12, FAT16, FAT32};
use super::paper::{Misstep, Stick};
use super::table::{DATE, MAKE};
use super::world::{Act, DRIVER, FILES, Got, World, done, listen, run};

/// Another program that wants to be the file server.
const OTHER: u64 = 13;

/// A file server and a driver with this stick.
fn with(stick: Stick) -> Rc<RefCell<World>> {
    let world = World::new();
    {
        let mut world = world.borrow_mut();
        world.add_driver(DRIVER, stick);
        // Until the stick is ready.
        world.program(FILES).acts.push_back(Act::Sleep(1_000));
    }
    world
}

/// Adds what a program does.
fn act(world: &Rc<RefCell<World>>, number: u64, acts: Vec<Act>) {
    world.borrow_mut().program(number).acts.extend(acts);
}

/// Returns the answers that a program has got since it has started to listen.
fn got(world: &Rc<RefCell<World>>, number: u64) -> Vec<Got> {
    world.borrow_mut().program(number).got.split_off(2)
}

fn put(text: &str) -> Act {
    Act::Put(0, text.as_bytes().to_vec())
}

/// Makes a file on stick 1.
fn open(path: &str) -> [Act; 2] {
    let path_length = path.len() as u64;
    [
        put(path),
        Act::Job(Request::Open {
            stick: 1,
            path: path_length,
            how: MAKE,
        }),
    ]
}

/// Writes to the end of a file on stick 1.
fn write(path: &str, bytes: &[u8]) -> [Act; 3] {
    [
        put(path),
        Act::Put(DATA as u64, bytes.to_vec()),
        Act::Job(Request::Write {
            stick: 1,
            path: path.len() as u64,
            position: END,
            bytes: bytes.len() as u64,
        }),
    ]
}

/// The three values of a job that has worked.
#[track_caller]
fn outcome(got: &Got) -> [u64; 3] {
    let Got::Job(
        Ok(Outcome {
            first,
            second,
            third,
        }),
        _,
    ) = got
    else {
        panic!("{got:?}");
    };
    [*first, *second, *third]
}

/// The error of a job.
#[track_caller]
fn failure(got: &Got) -> Error {
    match got {
        Got::Job(Err(error), _) | Got::Files(Err(error)) | Got::Devices(Err(error)) => *error,
        got => panic!("{got:?}"),
    }
}

fn state(stick: u64, is_writable: bool) -> Got {
    Got::Files(Ok(Answer::State { stick, is_writable }))
}

/// Everything that the log says.
fn log(world: &Rc<RefCell<World>>) -> Vec<String> {
    world.borrow().log.clone()
}

const READY: &str = "stick: /usb is a stick with FAT12, 1 MiB, 0781:5567";
const IGNORED: &str = "stick: ignored 0781:5567, because there is one already";
const IS_GONE: &str = "stick: /usb is gone";

#[test]
fn the_example_of_the_specification_works() {
    let world = with(image::in_mbr(FAT32));
    act(&world, FILES, vec![Act::Ask(Request::State)]);
    act(&world, FILES, open("a.txt").into());
    act(&world, FILES, write("a.txt", b"hello").into());
    act(&world, FILES, vec![Act::Ask(Request::Result)]);
    run(&world);

    let got = got(&world, FILES);
    assert_eq!(got[0], state(1, true));
    let [kind, size, time] = outcome(&got[1]);
    assert_eq!((kind, size), (1, 0));
    assert!((DATE..DATE + 10).contains(&time));
    let Got::Job(_, buffer) = &got[1] else {
        panic!()
    };
    assert!(buffer.starts_with(b"a.txt\0"));
    assert_eq!(outcome(&got[2]), [5, 5, 0]);
    // It can be fetched only once.
    assert_eq!(failure(&got[3]), Error::NotFound);

    let mut world = world.borrow_mut();
    let stick = &world.driver().device(1).stick;
    let start = stick.writable.start as usize * 512;
    let end = stick.writable.end as usize * 512;
    // The mark for "clean" has followed.
    image::assert_clean(&stick.bytes[start..end]);
}

#[test]
fn all_jobs_reach_the_library() {
    let world = with(image::plain(FAT12));
    let second = |text: &str| Act::Put(SECOND as u64, text.as_bytes().to_vec());
    act(&world, FILES, open("b").into());
    act(&world, FILES, write("b", b"0123456789").into());
    act(
        &world,
        FILES,
        vec![
            put("d"),
            Act::Job(Request::MakeFolder { stick: 1, path: 1 }),
            put("b"),
            second("d/c"),
            Act::Job(Request::Rename {
                stick: 1,
                path: 1,
                new: 3,
            }),
            put("d/C"),
            Act::Job(Request::LookUp { stick: 1, path: 3 }),
            Act::Job(Request::Read {
                stick: 1,
                path: 3,
                position: 2,
                bytes: 4,
            }),
            put("d"),
            second("a"),
            Act::Job(Request::List {
                stick: 1,
                path: 1,
                after: 1,
            }),
            second("c"),
            Act::Job(Request::List {
                stick: 1,
                path: 1,
                after: 1,
            }),
            put("d/c"),
            Act::Job(Request::Write {
                stick: 1,
                path: 3,
                position: 1,
                bytes: 1,
            }),
            Act::Job(Request::Remove {
                stick: 1,
                path: 3,
                kind: EntryKind::File,
            }),
            Act::Job(Request::Open {
                stick: 1,
                path: 3,
                how: How::Read,
            }),
        ],
    );
    run(&world);
    let got = got(&world, FILES);
    let data = |index: usize| match &got[index] {
        Got::Job(Ok(_), buffer) => &buffer[DATA..],
        got => panic!("{got:?}"),
    };
    assert_eq!(outcome(&got[2]), [0; 3]);
    assert_eq!(outcome(&got[3]), [0; 3]);
    assert_eq!(outcome(&got[4])[..2], [1, 10]);
    let Got::Job(_, buffer) = &got[4] else {
        panic!()
    };
    assert!(buffer.starts_with(b"d/c\0"));
    assert_eq!(outcome(&got[5]), [4, 0, 0]);
    assert!(data(5).starts_with(b"2345"));
    let [size, more, _] = outcome(&got[6]);
    assert_eq!((size, more), (19, 0));
    let mut entries = protocol::files::Entries::new(&data(6)[..19]);
    assert_eq!(entries.next().unwrap().unwrap().name, "c");
    assert_eq!(outcome(&got[7]), [0; 3]);
    assert_eq!(outcome(&got[8]), [1, 10, 0]);
    assert_eq!(outcome(&got[9]), [0; 3]);
    assert_eq!(failure(&got[10]), Error::NotFound);
}

#[test]
fn everybody_gets_an_answer_during_a_job() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.later(1_500, |world| world.driver().delay = 2_000);
    }
    act(&world, FILES, vec![Act::Sleep(1_000), put("a")]);
    let begin = || {
        Act::Ask(Request::Open {
            stick: 1,
            path: 1,
            how: MAKE,
        })
    };
    act(&world, FILES, vec![begin()]);
    for _ in 0..20 {
        act(
            &world,
            FILES,
            vec![
                Act::Sleep(100),
                Act::Ask(Request::State),
                Act::Ask(Request::Result),
                begin(),
            ],
        );
    }
    act(
        &world,
        FILES,
        vec![Act::Sleep(80_000), Act::Ask(Request::Result)],
    );
    run(&world);
    let got = got(&world, FILES);
    assert_eq!(got[0], Got::Files(Ok(Answer::Open)));
    for three in got[1..61].chunks(3) {
        assert_eq!(three[0], state(1, true));
        assert_eq!(three[1], Got::Files(Ok(Answer::Result(None))));
        assert_eq!(failure(&three[2]), Error::AlreadyExists);
    }
    assert!(matches!(got[61], Got::Files(Ok(Answer::Result(Some(_))))));
}

#[test]
fn a_job_can_be_wrong_in_many_ways() {
    let world = with(image::plain(FAT12));
    let word = Error::InvalidArgument;
    let look_up = |stick, path| Request::LookUp { stick, path };
    let read = |bytes| Request::Read {
        stick: 1,
        path: 1,
        position: 0,
        bytes,
    };
    let write = |bytes| Request::Write {
        stick: 1,
        path: 1,
        position: 0,
        bytes,
    };
    let rename = |new| Request::Rename {
        stick: 1,
        path: 1,
        new,
    };
    let list = |after| Request::List {
        stick: 1,
        path: 1,
        after,
    };
    let long = "a/".repeat(2_048);
    let cases: Vec<(&[u8], &[u8], Request, Error)> = vec![
        (b"a", b"", look_up(1, 4_097), word(Argument::Word2)),
        (b"a", b"", look_up(1, u64::MAX), word(Argument::Word2)),
        // Each of these paths breaks a rule.
        (b"/", b"", look_up(1, 1), word(Argument::Word2)),
        (b"/a", b"", look_up(1, 2), word(Argument::Word2)),
        (b"a/", b"", look_up(1, 2), word(Argument::Word2)),
        (b"a//b", b"", look_up(1, 4), word(Argument::Word2)),
        (b"a/..", b"", look_up(1, 4), word(Argument::Word2)),
        (b".", b"", look_up(1, 1), word(Argument::Word2)),
        (b"\xff", b"", look_up(1, 1), word(Argument::Word2)),
        (b"a\0", b"", look_up(1, 2), word(Argument::Word2)),
        (
            long.as_bytes(),
            b"",
            look_up(1, 4_096),
            word(Argument::Word2),
        ),
        (b"a", b"", read(0), word(Argument::Word4)),
        (b"a", b"", read(65_537), word(Argument::Word4)),
        (b"a", b"", write(0), word(Argument::Word4)),
        (b"a", b"", write(65_537), word(Argument::Word4)),
        (b"a", b"b", rename(4_097), word(Argument::Word3)),
        (b"a", b"/", rename(1), word(Argument::Word3)),
        (b"a", b"b/c", list(3), word(Argument::Word3)),
        (b"a", b"..", list(2), word(Argument::Word3)),
        (b"a", b"", list(4_097), word(Argument::Word3)),
        // A wrong path comes before a wrong stick.
        (b"/", b"", look_up(9, 1), word(Argument::Word2)),
        (b"a", b"", look_up(0, 1), Error::NotFound),
        (b"a", b"", look_up(2, 1), Error::NotFound),
        (b"a", b"", look_up(u64::MAX, 1), Error::NotFound),
    ];
    for (first, second, request, _) in &cases {
        act(
            &world,
            FILES,
            vec![
                Act::Put(0, first.to_vec()),
                Act::Put(SECOND as u64, second.to_vec()),
                Act::Job(*request),
            ],
        );
    }
    act(
        &world,
        FILES,
        vec![Act::Ask(Request::Result), Act::Ask(Request::State)],
    );
    run(&world);
    let got = got(&world, FILES);
    for ((path, _, request, error), got) in cases.iter().zip(&got) {
        assert_eq!(
            failure(got),
            *error,
            "{request:?} {:?}",
            &path[..path.len().min(9)]
        );
    }
    // Nothing has begun.
    assert_eq!(failure(&got[cases.len()]), Error::NotFound);
    assert_eq!(got[cases.len() + 1], state(1, true));
}

#[test]
fn a_client_needs_a_buffer_and_a_notification() {
    let world = with(image::plain(FAT12));
    let job = || Act::Ask(Request::LookUp { stick: 1, path: 0 });
    {
        let mut world = world.borrow_mut();
        // Its place goes to somebody else.
        world.end(FILES);
        world.add(OTHER);
    }
    act(
        &world,
        OTHER,
        vec![
            Act::Sleep(1_000),
            job(),
            Act::Ask(Request::Result),
            Act::Ask(Request::State),
            Act::Ask(Request::Buffer),
            job(),
            Act::Ask(Request::Buffer),
            Act::Ask(listen()),
            Act::Ask(listen()),
            Act::Job(Request::LookUp { stick: 1, path: 0 }),
        ],
    );
    run(&world);
    let got = world.borrow_mut().program(OTHER).got.clone();
    assert_eq!(failure(&got[0]), Error::NotAllowed);
    assert_eq!(failure(&got[1]), Error::NotFound);
    assert_eq!(got[2], state(1, true));
    assert_eq!(failure(&got[4]), Error::NotAllowed);
    assert_eq!(got[3], got[5]);
    assert_eq!(outcome(&got[8]), [2, 0, 0]);
}

#[test]
fn a_file_server_can_end_during_a_job() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.add(OTHER);
        // The job takes some seconds from here on.
        world.later(1_001, |world| {
            world.driver().delay = 100;
            world.end(FILES);
        });
    }
    act(&world, FILES, write("x", b"y").into());
    act(&world, FILES, open("a").into());
    let mut acts = vec![Act::Sleep(1_010)];
    for _ in 0..100 {
        acts.extend([
            Act::Ask(Request::Buffer),
            Act::Ask(listen()),
            Act::Sleep(100),
        ]);
    }
    acts.push(put("a"));
    acts.push(Act::Job(Request::LookUp { stick: 1, path: 1 }));
    act(&world, OTHER, acts);
    run(&world);
    let got = world.borrow_mut().program(OTHER).got.clone();
    let refused = got
        .iter()
        .take_while(|got| matches!(got, Got::Files(Err(Error::LimitReached))));
    let refused = refused.count();
    assert!((2..100).contains(&refused), "{refused}");
    assert!(
        got[refused..200]
            .iter()
            .all(|got| matches!(got, Got::Files(Ok(_))))
    );
    // The first client never knew it, but its file is there or not. It was in progress.
    assert!(matches!(
        &got[200],
        Got::Job(Ok(_) | Err(Error::NotFound), _)
    ));
}

#[test]
fn a_result_that_nobody_fetches_blocks_nobody() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.add(OTHER);
        world.later(1_500, |world| world.end(FILES));
    }
    let begun = Act::Ask(Request::LookUp { stick: 1, path: 0 });
    act(&world, FILES, vec![begun]);
    let look = Act::Job(Request::LookUp { stick: 1, path: 0 });
    let acts = vec![
        Act::Sleep(2_000),
        Act::Ask(Request::Buffer),
        Act::Ask(listen()),
        look,
    ];
    act(&world, OTHER, acts);
    run(&world);
    let got = world.borrow_mut().program(OTHER).got.clone();
    assert!(matches!(got[0], Got::Files(Ok(_))), "{got:?}");
    assert_eq!(outcome(&got[2]), [2, 0, 0]);
}

#[test]
fn a_path_ends_with_a_0() {
    let world = with(image::plain(FAT12));
    act(&world, FILES, open("a.txt").into());
    let look = Act::Job(Request::LookUp { stick: 1, path: 5 });
    act(&world, FILES, vec![put("A.TXTandmore"), look]);
    run(&world);
    let got = got(&world, FILES);
    let Got::Job(Ok(_), buffer) = &got[1] else {
        panic!("{got:?}")
    };
    assert!(buffer.starts_with(b"a.txt\0ndmore"));
}

#[test]
fn a_second_file_server_is_refused() {
    let world = with(image::plain(FAT12));
    world.borrow_mut().add(OTHER);
    act(
        &world,
        OTHER,
        vec![
            Act::Sleep(500),
            Act::Ask(Request::Buffer),
            Act::Ask(listen()),
            Act::Ask(Request::State),
            Act::Ask(Request::LookUp { stick: 1, path: 0 }),
        ],
    );
    run(&world);
    let got = world.borrow_mut().program(OTHER).got.clone();
    assert_eq!(failure(&got[0]), Error::LimitReached);
    assert_eq!(failure(&got[1]), Error::LimitReached);
    assert_eq!(got[2], state(1, true));
    assert_eq!(failure(&got[3]), Error::NotAllowed);
}

#[test]
fn nobody_speaks_both_protocols() {
    let world = with(image::plain(FAT12));
    world.borrow_mut().add(OTHER);
    let arrived = Act::AskDevices(arrived(1));
    act(
        &world,
        FILES,
        vec![Act::AskDevices(devices::Request::Buffer), arrived],
    );
    act(
        &world,
        OTHER,
        vec![
            Act::AskDevices(devices::Request::Buffer),
            Act::Ask(Request::Buffer),
            Act::Ask(listen()),
        ],
    );
    run(&world);
    let files = got(&world, FILES);
    assert_eq!(failure(&files[0]), Error::NotAllowed);
    assert_eq!(failure(&files[1]), Error::NotAllowed);
    let other = world.borrow_mut().program(OTHER).got.clone();
    assert_eq!(failure(&other[1]), Error::NotAllowed);
    assert_eq!(failure(&other[2]), Error::NotAllowed);
}

/// A device that a program offers by hand.
const fn arrived(device: u64) -> devices::Request {
    devices::Request::Arrived {
        device,
        maker: 1,
        model: 2,
    }
}

const LISTEN: devices::Request = devices::Request::Listen {
    notification: SlotName::own(9),
};

#[test]
fn a_driver_can_break_every_rule() {
    use devices::{Answer, Request};
    let world = World::new();
    world.borrow_mut().add(DRIVER);
    let requests = [
        (Request::Next, Err(Error::NotAllowed)),
        (arrived(1), Err(Error::NotAllowed)),
        (Request::Gone { device: 1 }, Err(Error::NotFound)),
        (done(1, 0), Err(Error::NotFound)),
        (LISTEN, Ok(Answer::Listen)),
        (arrived(1), Err(Error::NotAllowed)),
        (LISTEN, Ok(Answer::Listen)),
    ];
    let more = [
        (Request::Next, Ok(Answer::Next(None))),
        (arrived(5), Ok(Answer::Arrived { is_wanted: true })),
        (arrived(5), Err(Error::AlreadyExists)),
        (
            Request::Next,
            Ok(Answer::Next(Some(order(1, Task::Send { bytes: 31 })))),
        ),
        // The same one again.
        (
            Request::Next,
            Ok(Answer::Next(Some(order(1, Task::Send { bytes: 31 })))),
        ),
        (done(1, 32), Err(Error::InvalidArgument(Argument::Word3))),
        (
            done(1, u64::MAX),
            Err(Error::InvalidArgument(Argument::Word3)),
        ),
        (done(2, 31), Err(Error::NotFound)),
        (done(0, 31), Err(Error::NotFound)),
        (Request::Gone { device: 6 }, Err(Error::NotFound)),
        (done(1, 31), Ok(Answer::Done)),
        (done(1, 31), Err(Error::NotFound)),
        (
            Request::Next,
            Ok(Answer::Next(Some(order(2, Task::Receive { bytes: 36 })))),
        ),
        (Request::Gone { device: 5 }, Ok(Answer::Gone)),
        (done(2, 36), Err(Error::NotFound)),
        (Request::Next, Ok(Answer::Next(None))),
        (Request::Gone { device: 5 }, Err(Error::NotFound)),
    ];
    let first: Vec<_> = requests
        .iter()
        .map(|(request, _)| Act::AskDevices(*request))
        .collect();
    act(&world, DRIVER, first);
    act(&world, DRIVER, vec![Act::AskDevices(Request::Buffer)]);
    let second: Vec<_> = more
        .iter()
        .map(|(request, _)| Act::AskDevices(*request))
        .collect();
    act(&world, DRIVER, second);
    run(&world);
    let got = world.borrow_mut().program(DRIVER).got.clone();
    for (got, (request, expected)) in got.iter().zip(&requests) {
        assert_eq!(*got, Got::Devices(*expected), "{request:?}");
    }
    for (got, (request, expected)) in got[requests.len() + 1..].iter().zip(&more) {
        assert_eq!(*got, Got::Devices(*expected), "{request:?}");
    }
}

/// An order for device 5.
fn order(number: u64, task: Task) -> Order {
    Order {
        number: number.try_into().unwrap(),
        device: 5,
        task,
        milliseconds: 30_000,
    }
}

#[test]
fn eight_drivers_have_room() {
    let world = World::new();
    for number in 21..30 {
        world.borrow_mut().add(number);
        act(
            &world,
            number,
            vec![
                Act::AskDevices(devices::Request::Buffer),
                Act::AskDevices(LISTEN),
            ],
        );
    }
    // One of them ends. So there is room for the last one.
    act(
        &world,
        29,
        vec![
            Act::Do(Box::new(|world| world.end(23))),
            Act::AskDevices(LISTEN),
            Act::AskDevices(devices::Request::Buffer),
        ],
    );
    run(&world);
    for number in (21..29).filter(|number| *number != 23) {
        let got = world.borrow_mut().program(number).got.clone();
        assert!(got.iter().all(|got| matches!(got, Got::Devices(Ok(_)))));
    }
    let got = world.borrow_mut().program(29).got.clone();
    assert_eq!(failure(&got[0]), Error::LimitReached);
    assert_eq!(failure(&got[1]), Error::LimitReached);
    assert!(matches!(
        got[2..],
        [Got::Devices(Ok(_)), Got::Devices(Ok(_))]
    ));
}

#[test]
fn each_stick_gets_a_new_number() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.later(2_000, |world| world.driver().pull(1));
        world.later(1_000, |world| world.driver().plug(2, image::plain(FAT12)));
    }
    act(
        &world,
        FILES,
        vec![
            Act::Ask(Request::State),
            Act::Sleep(1_500),
            Act::Ask(Request::State),
            Act::Sleep(2_000),
            Act::Ask(Request::State),
            Act::Job(Request::LookUp { stick: 1, path: 0 }),
            Act::Job(Request::LookUp { stick: 2, path: 0 }),
        ],
    );
    run(&world);
    let got = got(&world, FILES);
    assert_eq!(got[..3], [state(1, true), state(0, false), state(2, true)]);
    assert_eq!(failure(&got[3]), Error::NotFound);
    assert_eq!(outcome(&got[4]), [2, 0, 0]);
    assert_eq!(log(&world), [READY, IS_GONE, READY]);
}

#[test]
fn a_second_stick_is_ignored() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        // This one waits until it is clear whether the first one can be used.
        world.add_driver(22, image::plain(FAT12));
        world.later(3_000, |world| {
            world
                .program(22)
                .driver
                .as_mut()
                .unwrap()
                .plug(2, image::plain(FAT12));
        });
        world.later(1_000, |world| world.driver().pull(1));
        world.later(1_000, |world| {
            world
                .program(22)
                .driver
                .as_mut()
                .unwrap()
                .plug(3, image::plain(FAT12));
        });
    }
    run(&world);
    assert_eq!(log(&world), [READY, IGNORED, IGNORED, IS_GONE, READY]);
    let mut world = world.borrow_mut();
    let driver = world.program(22).driver.as_mut().unwrap();
    let is_forgotten: Vec<_> = driver
        .devices
        .iter()
        .map(|device| device.is_forgotten)
        .collect();
    assert_eq!(is_forgotten, [true, true, false]);
    assert!(driver.device(1).stick.orders == 0 && driver.device(2).stick.orders == 0);
}

#[test]
fn a_device_that_cannot_be_used_makes_room_for_the_next() {
    let world = with(Stick::new(vec![0; 51_200], 512, 0..0));
    world.borrow_mut().driver().plug(2, image::plain(FAT12));
    act(&world, FILES, vec![Act::Ask(Request::State)]);
    run(&world);
    let reason = "it has no file system of the kind FAT";
    let refused = format!("WARN stick: Hyle cannot use the stick 0781:5567: {reason}");
    assert_eq!(log(&world), [refused.as_str(), READY]);
    assert!(world.borrow_mut().driver().device(1).is_forgotten);
    assert_eq!(got(&world, FILES), [state(1, true)]);
}

#[test]
fn a_driver_that_hangs_is_ignored() {
    // Before the stick is ready, and in the middle of a job.
    for (orders, expected) in [(4, 1), (40, 2)] {
        let world = with(image::plain(FAT12));
        {
            let mut world = world.borrow_mut();
            world.driver().hangs_after = Some(orders);
            world.later(60_000, |world| {
                // It comes to life again.
                let driver = world.driver();
                driver.hangs_after = None;
                driver.pull_silently(1);
                driver.plug(2, image::plain(FAT12));
            });
        }
        act(&world, FILES, open("a").into());
        act(&world, FILES, write("a", b"b").into());
        act(&world, FILES, write("a", b"c").into());
        act(
            &world,
            FILES,
            vec![Act::Sleep(70_000), Act::Ask(Request::State)],
        );
        run(&world);
        let log = log(&world);
        assert_eq!(log.len(), expected + 1, "{log:?}");
        assert!(
            log[expected - 1].ends_with("its driver does not answer"),
            "{log:?}"
        );
        assert_eq!(log[expected], READY);
        let got = got(&world, FILES);
        assert_eq!(*got.last().unwrap(), state(expected as u64, true));
        assert!(got.iter().any(|got| matches!(got, Got::Job(Err(_), _))));
    }
}

#[test]
fn a_driver_can_end_at_any_time() {
    for time in (1..60).chain([1_005, 1_020, 1_050]) {
        let world = with(image::plain(FAT12));
        {
            let mut world = world.borrow_mut();
            world.later(time, |world| world.end(DRIVER));
            world.later(5_000, |world| {
                world.add_driver(22, image::plain(FAT12));
            });
        }
        act(&world, FILES, open("a").into());
        act(&world, FILES, write("a", &[1; 60_000]).into());
        act(
            &world,
            FILES,
            vec![Act::Sleep(9_000), Act::Ask(Request::State)],
        );
        run(&world);
        let got = got(&world, FILES);
        assert!(matches!(
            got.last(),
            Some(Got::Files(Ok(Answer::State { stick: 1 | 2, .. })))
        ));
        for got in &got[..got.len() - 1] {
            if let Got::Job(Err(error), _) = got {
                assert!(matches!(*error, DISK_FAILED | Error::NotFound), "{error:?}");
            }
        }
        assert_eq!(log(&world).last().unwrap(), READY);
    }
}

#[test]
fn a_job_that_takes_too_long_ends_the_stick() {
    let world = with(image::plain(FAT12));
    world
        .borrow_mut()
        .later(1_001, |world| world.driver().delay = 20_000);
    act(&world, FILES, open("a").into());
    act(
        &world,
        FILES,
        vec![Act::Ask(Request::State), Act::Sleep(60_000)],
    );
    run(&world);
    let got = got(&world, FILES);
    assert_eq!(failure(&got[0]), DISK_FAILED);
    let late = "WARN stick: given up: a request has taken too long";
    assert_eq!(log(&world), [READY, late]);
    let mut world = world.borrow_mut();
    // It hears of that as soon as it has finished the last order.
    assert!(world.driver().device(1).is_forgotten);
    assert!((150_000..175_000).contains(&world.now), "{}", world.now);
}

#[test]
fn a_new_device_waits_for_the_old_order() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.later(1_001, |world| world.driver().delay = 28_000);
        // This one arrives while the driver is still busy with the old one.
        world.later(90_010, |world| {
            world.driver().plug(2, image::plain(FAT12));
            world.driver().delay = 1;
        });
    }
    act(&world, FILES, open("a").into());
    act(
        &world,
        FILES,
        vec![Act::Sleep(60_000), Act::Ask(Request::State)],
    );
    run(&world);
    let got = got(&world, FILES);
    assert_eq!(failure(&got[0]), DISK_FAILED);
    assert_eq!(got[1], state(2, true));
}

#[test]
fn clocks_can_come_and_go() {
    for time in (0..30).step_by(3).chain([1_002, 1_010, 1_030, 1_500]) {
        let world = with(image::plain(FAT12));
        {
            let mut world = world.borrow_mut();
            world.later(time, World::end_clock);
            world.later(500, World::start_clock);
            world.driver().hangs_after = Some(1_400);
        }
        act(&world, FILES, open("a").into());
        for _ in 0..300 {
            act(&world, FILES, write("a", b"b").into());
        }
        run(&world);
        let log = log(&world);
        assert_eq!(
            log,
            [READY, "WARN stick: given up: its driver does not answer"],
            "{time}"
        );
        // The new clock has said when the time was over.
        assert!(
            (35_000..40_000).contains(&world.borrow().now),
            "{}",
            world.borrow().now
        );
    }
}

#[test]
fn an_alarm_is_lost_with_its_clock() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.later(1_000, |world| {
            world.end_clock();
            world.start_clock();
        });
        world.driver().hangs_after = Some(10);
    }
    run(&world);
    let log = log(&world);
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(log[0].ends_with("its driver does not answer"), "{log:?}");
}

#[test]
fn everything_works_without_a_clock() {
    let mut stick = image::plain(FAT12);
    stick.not_ready = 3;
    let world = with(stick);
    world.borrow_mut().end_clock();
    act(&world, FILES, open("a").into());
    act(&world, FILES, write("a", &[1; 30_000]).into());
    run(&world);
    let got = got(&world, FILES);
    // The time in the zone of nobody.
    assert_eq!(outcome(&got[0]), [1, 0, 315_532_800]);
    assert_eq!(outcome(&got[1]), [30_000, 30_000, 0]);
    let mut world = world.borrow_mut();
    // Nobody could wait for a second, so the mark has come at once.
    image::assert_clean(&world.driver().device(1).stick.bytes);
}

#[test]
fn without_a_clock_the_next_message_ends_a_hanging_driver() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.end_clock();
        world.driver().hangs_after = Some(60);
        world.add(OTHER);
    }
    act(&world, FILES, open("a").into());
    act(&world, FILES, write("a", b"b").into());
    let look = [Act::Sleep(50_000), Act::Ask(Request::State)];
    act(&world, OTHER, look.into());
    act(&world, OTHER, vec![Act::Ask(Request::State)]);
    run(&world);
    let last = log(&world).pop().unwrap();
    assert_eq!(last, "WARN stick: given up: its driver does not answer");
    assert_eq!(failure(got(&world, FILES).last().unwrap()), DISK_FAILED);
    assert_eq!(world.borrow_mut().program(OTHER).got[1], state(0, false));
}

#[test]
fn a_counter_that_stands_still_ends_no_time_too_early() {
    let world = with(image::plain(FAT12));
    {
        let mut world = world.borrow_mut();
        world.make_unsteady();
        world.driver().hangs_after = Some(60);
    }
    act(&world, FILES, open("a").into());
    for _ in 0..30 {
        act(&world, FILES, write("a", b"b").into());
    }
    run(&world);
    let log = log(&world);
    assert_eq!(
        log,
        [READY, "WARN stick: given up: its driver does not answer"]
    );
    let now = world.borrow().now;
    // It can take one alarm more until the server knows how late it is.
    assert!((35_000..75_000).contains(&now), "{now}");
}

#[test]
fn a_long_search_takes_messages() {
    // The tables of a FAT32 have many sectors, and the first clusters are all in use.
    let mut stick = image::plain(FAT32);
    let table = 32 * 512;
    for entry in stick.bytes[table + 12..table + 60_000 * 4]
        .as_chunks_mut::<4>()
        .0
    {
        entry.copy_from_slice(&[0xff, 0xff, 0xff, 0x0f]);
    }
    let world = with(stick);
    act(&world, FILES, open("a").into());
    act(&world, FILES, write("a", b"b").into());
    run(&world);
    assert_eq!(outcome(&got(&world, FILES)[1]), [1, 1, 0]);
}

#[test]
fn the_log_has_at_most_twenty_lines_in_a_minute() {
    let world = with(image::plain(FAT12));
    for number in 0..50 {
        world.borrow_mut().later(100, move |world| {
            world.driver().plug(number + 2, image::plain(FAT12));
        });
    }
    world.borrow_mut().later(61_000, |world| {
        world.driver().plug(100, image::plain(FAT12));
    });
    run(&world);
    assert_eq!(log(&world).len(), 21);
}

#[test]
fn a_client_that_changes_its_buffer_during_a_job_changes_nothing() {
    let world = with(image::plain(FAT12));
    act(&world, FILES, open("a").into());
    act(
        &world,
        FILES,
        vec![
            Act::Put(DATA as u64, vec![7; 60_000]),
            Act::Ask(Request::Write {
                stick: 1,
                path: 1,
                position: 0,
                bytes: 60_000,
            }),
            Act::Put(0, vec![b'/'; 70_000]),
            Act::Sleep(5_000),
            Act::Ask(Request::Result),
            put("a"),
            Act::Job(Request::Read {
                stick: 1,
                path: 1,
                position: 0,
                bytes: 65_536,
            }),
        ],
    );
    run(&world);
    let got = got(&world, FILES);
    assert_eq!(outcome(&got[3]), [60_000, 0, 0]);
    let Got::Job(_, buffer) = &got[3] else {
        panic!()
    };
    assert!(buffer[DATA..][..60_000].iter().all(|byte| *byte == 7));
}

#[test]
fn half_of_the_usual_stack_is_enough() {
    // The program has 256 KiB. This build is less optimized than that of the program.
    let thread = std::thread::Builder::new().stack_size(128 << 10).spawn(|| {
        let mut stick = image::plain(FAT16);
        stick.missteps.insert(60, Misstep::Line);
        let world = with(stick);
        act(
            &world,
            FILES,
            vec![
                put("folder"),
                Act::Job(Request::MakeFolder { stick: 1, path: 6 }),
            ],
        );
        for name in ["folder/a", "folder/a file with a long name"] {
            act(&world, FILES, open(name).into());
            act(&world, FILES, write(name, &[7; 65_536]).into());
        }
        run(&world);
        assert!(
            got(&world, FILES)
                .iter()
                .all(|got| matches!(got, Got::Job(Ok(_), _)))
        );
    });
    thread.unwrap().join().unwrap();
}

#[test]
fn an_open_that_must_be_new_reaches_the_stick() {
    let world = with(image::plain(FAT12));
    let how = How::Write {
        also_read: true,
        append: true,
        create: Create::MustBeNew,
        empty: false,
    };
    let job = || {
        Act::Job(Request::Open {
            stick: 1,
            path: 1,
            how,
        })
    };
    act(&world, FILES, vec![put("n"), job(), job()]);
    run(&world);
    let got = got(&world, FILES);
    assert_eq!(outcome(&got[0])[0], 1);
    assert_eq!(failure(&got[1]), Error::AlreadyExists);
}
