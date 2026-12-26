//! What the server does with its clients: wrong requests, programs that end, and drivers that hang
//! or lie.

use std::cell::RefCell;
use std::rc::Rc;

use protocol::files::{DISK_FAILED, EntryKind, How};
use protocol::stick::{self, Answer, DATA, SECOND};
use protocol::usb_devices::{self, Ending, Order, Task};
use protocol::{Argument, Error, Failure, Message, TypedRequest as _};
use runtime::root::Mapping;

use crate::client::{FILES, Files};
use crate::device::Part::Data;
use crate::device::{MS, READ, Trouble, WRITE};
use crate::driver::Driver;
use crate::images::{pattern, usual};
use crate::random::Random;
use crate::start::{DRIVER, check_later, with_stick};
use crate::world::{World, run};

const fn wrong(argument: Argument) -> Error {
    Error::InvalidArgument(argument)
}

/// All jobs for this stick, with a path of this length and good words otherwise.
fn jobs(stick: u64, path: u64) -> [stick::Request; 8] {
    use stick::Request;

    let (after, new, position, bytes) = (0, 1, 0, 1);
    [
        Request::LookUp { stick, path },
        Request::List { stick, path, after },
        Request::MakeFolder { stick, path },
        Request::Remove {
            stick,
            path,
            kind: EntryKind::File,
        },
        Request::Rename { stick, path, new },
        Request::Read {
            stick,
            path,
            position,
            bytes,
        },
        Request::Write {
            stick,
            path,
            position,
            bytes,
        },
        Request::Open {
            stick,
            path,
            how: How::Read,
        },
    ]
}

/// "The caller has no buffer, or has not called `listen`: `NotAllowed`", before all others.
#[test]
fn a_file_server_that_is_not_ready() {
    for (has_buffer, has_listened) in [(false, false), (true, false), (false, true)] {
        run(move |world| async move {
            let driver = Driver::new(&world, DRIVER);
            driver.plug(usual());
            if has_buffer {
                world.ask(FILES, stick::Request::Buffer).await.unwrap();
            }
            if has_listened {
                let notification = world.bell();
                let listen = stick::Request::Listen { notification };
                assert_eq!(world.ask(FILES, listen).await, Ok(Answer::Listen));
            }
            world.sleep(1_000 * MS).await;
            for (stick, path) in [(1, 1), (0, 5_000), (77, 1)] {
                for job in jobs(stick, path) {
                    let answer = world.ask(FILES, job).await;
                    assert_eq!(answer, Err(Error::NotAllowed.into()), "{job:?}");
                }
            }
            let answer = world.ask(FILES, stick::Request::Result).await;
            assert_eq!(answer, Err(Error::NotFound.into()));
        });
    }
}

/// "A kind or `how` that does not exist counts before all others, because the request cannot be read
/// then": also before `NotAllowed`, and before a wrong length.
#[test]
fn a_kind_that_does_not_exist() {
    fn requests(stick: u64) -> Vec<(Message, Argument)> {
        let mut requests = Vec::new();
        for path in [1, 5_000] {
            for number in [0, 3, 1 << 32 | 1, u64::MAX] {
                let kind = EntryKind::File;
                let mut message = stick::Request::Remove { stick, path, kind }.encode();
                message.words[2] = number;
                requests.push((message, Argument::Word3));
            }
            for number in [0, 4, 5, 33, 34, 64, 1 << 32 | 1, u64::MAX] {
                let how = How::Read;
                let mut message = stick::Request::Open { stick, path, how }.encode();
                message.words[2] = number;
                requests.push((message, Argument::Word3));
            }
        }
        requests
    }

    run(|world| async move {
        for (message, word) in requests(7) {
            let text = format!("{message:?}");
            let answer = world.call_raw(FILES, message).await;
            assert_eq!(answer, wrong(word).encode(), "{text}");
        }
    });
    with_stick(usual(), |files, _, _| async move {
        files.put(0, b"Readme");
        let stick = files.stick();
        files
            .begin(stick::Request::LookUp { stick, path: 6 })
            .await
            .unwrap();
        // There is a job, too.
        for (message, word) in requests(stick) {
            let answer = files.world().call_raw(FILES, message).await;
            assert_eq!(answer, wrong(word).encode());
        }
        assert_eq!(files.finish().await.unwrap().second, 7);
    });
}

/// "Whoever speaks one of the two protocols cannot use the other one." The page does not say with
/// which error it fails.
#[test]
fn one_protocol_for_each_program() {
    // The place of `files` is free here, and a driver does not get it.
    run(|world| async move {
        let _driver = Raw::new(&world, DRIVER).await.unwrap();
        assert!(world.ask(DRIVER, stick::Request::Buffer).await.is_err());
        let notification = world.bell();
        let listen = stick::Request::Listen { notification };
        assert!(world.ask(DRIVER, listen).await.is_err());
        let files = Files::new(&world).await;
        let stick = Driver::new(&world, DRIVER + 1).plug(usual());
        files.find(&stick).await;
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");

        assert!(Raw::new(&world, FILES).await.is_err());
        let notification = world.bell();
        let listen = usb_devices::Request::Listen { notification };
        assert!(world.ask(FILES, listen).await.is_err());
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
}

/// "A length is above 4,096, […] or a number of bytes is not from 1 to 65,536: `InvalidArgument`
/// with the number of the word."
#[test]
fn wrong_numbers_in_jobs() {
    use Argument::{Word2, Word3, Word4};
    use stick::Request;

    with_stick(usual(), |files, _, _| async move {
        files.put(0, &[b'a'; SECOND]);
        files.put(SECOND, &[b'b'; SECOND]);
        // Without a stick with this number, wrong words count first all the same.
        for stick in [files.stick(), 0, 99] {
            for path in [4_097, 1 << 32, 1 << 32 | 1, u64::MAX] {
                for job in jobs(stick, path) {
                    assert_eq!(files.begin(job).await, Err(wrong(Word2)), "{job:?}");
                }
                let (after, new) = (path, path);
                let list = Request::List {
                    stick,
                    path: 1,
                    after,
                };
                assert_eq!(files.begin(list).await, Err(wrong(Word3)));
                let rename = Request::Rename {
                    stick,
                    path: 1,
                    new,
                };
                assert_eq!(files.begin(rename).await, Err(wrong(Word3)));
                let both = Request::Rename { stick, path, new };
                assert_eq!(files.begin(both).await, Err(wrong(Word2)));
            }
            for bytes in [0, 65_537, 1 << 32 | 1, u64::MAX] {
                for path in [1, 4_097] {
                    let position = 0;
                    let word = if path == 1 { Word4 } else { Word2 };
                    let read = Request::Read {
                        stick,
                        path,
                        position,
                        bytes,
                    };
                    assert_eq!(files.begin(read).await, Err(wrong(word)));
                    let write = Request::Write {
                        stick,
                        path,
                        position,
                        bytes,
                    };
                    assert_eq!(files.begin(write).await, Err(wrong(word)));
                }
            }
        }
        // No job has begun.
        assert_eq!(files.result().await, Err(Error::NotFound));
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
}

/// "A path or name is not valid UTF-8 or breaks the rules above: the same with the word of its
/// length." The rules: "names with one `/` between them, without one at the start or the end",
/// "no `.` and no `..`".
#[test]
fn wrong_paths_in_jobs() {
    with_stick(usual(), |files, _, _| async move {
        let paths: [&[u8]; 16] = [
            b"/",
            b"/Readme",
            b"Photos/",
            b"Photos//One.jpg",
            b"//",
            b".",
            b"..",
            b"./Readme",
            b"Photos/.",
            b"Photos/..",
            b"Photos/../Readme",
            b"Photos/./One.jpg",
            b"\xff",
            b"Read\xc3",
            b"\xed\xa0\x80",
            b"\xc0\xaf",
        ];
        let stick = files.stick();
        for path in paths {
            files.put(0, path);
            files.put(SECOND, b"b");
            for job in jobs(stick, path.len() as u64) {
                let error = files.begin(job).await;
                assert_eq!(error, Err(wrong(Argument::Word2)), "{path:?}, {job:?}");
            }
            files.put(0, b"Photos");
            files.put(SECOND, path);
            let size = path.len() as u64;
            let rename = stick::Request::Rename {
                stick,
                path: 6,
                new: size,
            };
            let error = files.begin(rename).await;
            assert_eq!(error, Err(wrong(Argument::Word3)), "{path:?}");
            let list = stick::Request::List {
                stick,
                path: 6,
                after: size,
            };
            let error = files.begin(list).await;
            assert_eq!(error, Err(wrong(Argument::Word3)), "{path:?}");
        }
        assert_eq!(files.names("").await.unwrap().len(), 3);
        // A path with 4,096 bytes is allowed, and leads nowhere here.
        let long = "x/".repeat(2_047) + "xy";
        assert_eq!(long.len(), 4_096);
        assert_eq!(files.look_up(&long).await, Err(Error::NotFound));
    });
}

/// "3. There is a job already […]: `AlreadyExists`. 4. There is no stick with this number:
/// `NotFound`."
#[test]
fn the_order_of_errors() {
    with_stick(usual(), |files, _, _| async move {
        files.put(0, b"Readme");
        files.put(SECOND, b"b");
        let stick = files.stick();
        for number in [0, stick + 1, u64::MAX] {
            for job in jobs(number, 6) {
                assert_eq!(files.begin(job).await, Err(Error::NotFound));
            }
        }
        let job = stick::Request::LookUp { stick, path: 6 };
        files.begin(job).await.unwrap();
        for number in [stick, 0, stick + 1] {
            for job in jobs(number, 6) {
                assert_eq!(files.begin(job).await, Err(Error::AlreadyExists));
            }
            for job in jobs(number, 5_000) {
                assert_eq!(files.begin(job).await, Err(wrong(Argument::Word2)));
            }
        }
        assert_eq!(files.finish().await.unwrap().first, 1);
    });
}

/// Messages that are no request of either protocol.
#[test]
fn requests_that_nobody_knows() {
    with_stick(usual(), |files, _, _| async move {
        let world = files.world();
        for label in [
            0,
            1,
            0xf_0002,
            0xf_0016,
            0x10_0002,
            0x10_0013,
            0x10_0028,
            0x6_0010,
            u64::MAX,
        ] {
            for client in [FILES, DRIVER, 99] {
                let message = Message {
                    label,
                    words: [1; 4],
                    capability: None,
                };
                let answer = world.call_raw(client, message).await;
                assert_eq!(answer, Error::UnknownOperation.encode(), "{label:x}");
            }
        }
        // "`InvalidArgument` and 0 in word 1, if a word that it does not use is not 0"
        for label in [0x10_0011, 0x10_0012, 0xf_0013] {
            let message = Message {
                label,
                words: [0, 0, 0, 1],
                capability: None,
            };
            let answer = world.call_raw(FILES, message).await;
            assert_eq!(answer, wrong(Argument::Unused).encode());
        }
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
}

/// "The caller has not called `listen`: `NotAllowed`. It has called `looked` before, or the server
/// is `stick`: `AlreadyExists`."
#[test]
fn looked_is_for_another_server() {
    with_stick(usual(), |files, _, _| async move {
        let world = files.world();
        let message = Message {
            label: 0xf_0015,
            words: [0; 4],
            capability: None,
        };
        for (client, error) in [
            (DRIVER, Error::AlreadyExists),
            (DRIVER, Error::AlreadyExists),
            (FILES, Error::NotAllowed),
            (99, Error::NotAllowed),
        ] {
            let answer = world.call_raw(client, message).await;
            assert_eq!(answer, error.encode(), "{client}");
        }
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
}

/// "If not, it deletes the capability and answers `InvalidArgument` with 5 in word 1. An older
/// Notification then stays", and "that one replaces the first".
#[test]
fn another_notification() {
    with_stick(usual(), |files, _, _| async move {
        let world = files.world().clone();
        let old = world.bell();
        let listen = |notification| stick::Request::Listen { notification };
        assert_eq!(world.ask(FILES, listen(old)).await, Ok(Answer::Listen));
        assert_eq!(world.signals(old), 1);
        for bad in [world.object(), {
            let gone = world.bell();
            world.destroy(gone);
            gone
        }] {
            let answer = world.ask(FILES, listen(bad)).await;
            assert_eq!(answer, Err(wrong(Argument::Capability).into()));
        }
        files.put(0, b"Readme");
        let job = stick::Request::LookUp {
            stick: files.stick(),
            path: 6,
        };
        files.begin(job).await.unwrap();
        world.sleep(1_000 * MS).await;
        assert_eq!(world.signals(old), 2, "the older one stays");
        assert_eq!(files.result().await.unwrap().unwrap().first, 1);

        let new = world.bell();
        assert_eq!(world.ask(FILES, listen(new)).await, Ok(Answer::Listen));
        files.put(0, b"Readme");
        files.begin(job).await.unwrap();
        world.sleep(1_000 * MS).await;
        assert_eq!((world.signals(old), world.signals(new)), (2, 2));
        // The client takes it back in the middle of a job.
        files.result().await.unwrap();
        world.destroy(new);
        files.put(0, b"Readme");
        files.begin(job).await.unwrap();
        world.sleep(1_000 * MS).await;
        assert_eq!(files.result().await.unwrap().unwrap().first, 1);
    });
}

/// "**There is room for one client**", and "`buffer` fails with `LimitReached` until the first has
/// ended", as at the disk.
#[test]
fn only_one_file_server() {
    with_stick(usual(), |files, _, stick| async move {
        let world = files.world().clone();
        let full = || Some(Failure::from(Error::LimitReached));
        assert_eq!(Files::with_number(&world, 60).await.err(), full());
        let notification = world.bell();
        let listen = stick::Request::Listen { notification };
        assert_eq!(world.ask(60, listen).await.err(), full());
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");

        world.end(FILES);
        let next = Files::with_number(&world, 60).await.unwrap();
        next.find(&stick).await;
        assert_eq!(next.result().await, Err(Error::NotFound));
        // "It is full of zeros at first, also if another client had these Pages before."
        assert!(next.take(0, 18 * 4_096).iter().all(|byte| *byte == 0));
        next.copy("new", b"new").await.unwrap();
        check_later(&next, &stick).await;
    });
}

/// "A job that an earlier client has begun runs to its end. Until then, `buffer` fails with
/// `LimitReached` for the new one, at once"
#[test]
fn a_job_of_a_file_server_that_has_ended() {
    with_stick(usual(), |files, _, stick| async move {
        let world = files.world().clone();
        let slow = Trouble::Slow(Data, 5_000);
        stick.borrow_mut().fail(WRITE, 0, 1, slow);
        files.put(0, b"made");
        let job = stick::Request::MakeFolder {
            stick: files.stick(),
            path: 4,
        };
        files.begin(job).await.unwrap();
        world.sleep(1_000 * MS).await;
        world.end(FILES);
        let start = world.now();
        let mut refused = 0;
        let next = loop {
            let before = world.now();
            match Files::with_number(&world, 60).await {
                Ok(next) => break next,
                Err(error) => assert_eq!(error, Error::LimitReached.into()),
            }
            assert!(world.now() - before < 10 * MS, "not at once");
            refused += 1;
            world.sleep(100 * MS).await;
            assert!(world.now() - start < 60_000 * MS);
        };
        assert!(refused > 30, "{refused}: the job was not over");
        next.find(&stick).await;
        assert_eq!(next.result().await, Err(Error::NotFound), "not its job");
        assert!(next.look_up("made").await.unwrap().is_folder);
        check_later(&next, &stick).await;
    });
}

/// A driver that carries out its orders by hand.
struct Raw {
    world: World,
    number: u64,
    buffer: Mapping,
}

impl Raw {
    async fn new(world: &World, number: u64) -> Result<Self, Failure> {
        use usb_devices::{Answer, Request};

        let Answer::Buffer(buffer) = world.ask(number, Request::Buffer).await? else {
            panic!("another answer");
        };
        let notification = world.bell();
        world.ask(number, Request::Listen { notification }).await?;
        let buffer = world.root(number).map_shared(buffer.number, None);
        Ok(Self {
            world: world.clone(),
            number,
            buffer: buffer.unwrap(),
        })
    }

    async fn arrive(&self, device: u64) -> Result<bool, Failure> {
        let request = usb_devices::Request::Arrived {
            device,
            maker: 1,
            model: 2,
        };
        let answer = self.world.ask(self.number, request).await?;
        Ok(answer == usb_devices::Answer::Arrived { is_wanted: true })
    }

    async fn gone(&self, device: u64) -> Result<(), Failure> {
        let request = usb_devices::Request::Gone { device };
        self.world.ask(self.number, request).await.map(drop)
    }

    async fn next(&self) -> Option<Order> {
        let answer = self.world.ask(self.number, usb_devices::Request::Next);
        match answer.await.unwrap() {
            usb_devices::Answer::Next(order) => order,
            answer => panic!("{answer:?}"),
        }
    }

    /// Waits for an order.
    async fn order(&self) -> Order {
        for _ in 0..1_000 {
            if let Some(order) = self.next().await {
                return order;
            }
            self.world.sleep(MS).await;
        }
        panic!("no order: {:#?}", self.world.lines());
    }

    async fn done(&self, order: u64, ending: Ending, bytes: u64) -> Result<(), Failure> {
        let request = usb_devices::Request::Done {
            order,
            ending,
            bytes,
        };
        self.world.ask(self.number, request).await.map(drop)
    }
}

/// The example of the page about devices, and its table of the operations.
#[test]
fn the_first_orders() {
    run(|world| async move {
        let driver = Raw::new(&world, DRIVER).await.unwrap();
        assert_eq!(driver.next().await, None);
        assert_eq!(driver.arrive(1).await, Ok(true));
        let first = driver.order().await;
        assert_eq!((first.device, first.task), (1, Task::Send { bytes: 31 }));
        assert_eq!(driver.next().await, Some(first), "the same order again");
        let mut command = [0; 31];
        driver.buffer.read(0, &mut command).unwrap();
        // INQUIRY with 36 bytes, for the first unit.
        assert_eq!(command[..4], *b"USBC");
        assert_eq!(command[8..12], [36, 0, 0, 0]);
        assert_eq!(command[12..20], [0x80, 0, 6, 0x12, 0, 0, 0, 36]);

        // "Errors, in order: […] More bytes than ordered: 3. The order is not the current one:
        // `NotFound`."
        let number = first.number.get();
        let worked = Ending::Worked;
        let more = driver.done(number, worked, 32).await;
        assert_eq!(more, Err(wrong(Argument::Word3).into()));
        for other in [0, number + 1, u64::MAX] {
            let error = driver.done(other, worked, 31).await;
            assert_eq!(error, Err(Error::NotFound.into()));
        }
        assert_eq!(driver.next().await, Some(first), "nothing has changed");
        driver.done(number, worked, 31).await.unwrap();
        let error = driver.done(number, worked, 31).await;
        assert_eq!(error, Err(Error::NotFound.into()), "only once");
        let second = driver.order().await;
        assert_eq!(second.task, Task::Receive { bytes: 36 });
        assert!(second.number > first.number);

        // "An order for this device has ended with that too, and needs no `done`."
        assert_eq!(driver.gone(2).await, Err(Error::NotFound.into()));
        assert_eq!(driver.arrive(1).await, Err(Error::AlreadyExists.into()));
        driver.gone(1).await.unwrap();
        let error = driver.done(second.number.get(), worked, 36).await;
        assert_eq!(error, Err(Error::NotFound.into()));
        assert_eq!(driver.gone(1).await, Err(Error::NotFound.into()));
        world.sleep(1_000 * MS).await;
        assert_eq!(driver.next().await, None);
        // The next one begins like the first.
        assert_eq!(driver.arrive(2).await, Ok(true));
        let order = driver.order().await;
        assert_eq!((order.device, order.task), (2, Task::Send { bytes: 31 }));
        assert!(order.number > second.number);
    });
}

/// "The caller has not called `listen` or has no buffer: `NotAllowed`", and the same for `next`.
#[test]
fn a_driver_that_is_not_ready() {
    use usb_devices::Request;

    run(|world| async move {
        let arrived = Request::Arrived {
            device: 1,
            maker: 1,
            model: 1,
        };
        let refused = Err(Error::NotAllowed.into());
        assert_eq!(world.ask(30, arrived).await, refused);
        assert_eq!(world.ask(30, Request::Next).await, refused);
        world.ask(30, Request::Buffer).await.unwrap();
        assert_eq!(world.ask(30, arrived).await, refused);
        let notification = world.bell();
        world
            .ask(31, Request::Listen { notification })
            .await
            .unwrap();
        assert_eq!(world.ask(31, arrived).await, refused);
        assert_eq!(world.ask(31, Request::Next).await, refused);
    });
}

/// "Up to 8 drivers can be clients at once", and "8 other programs are clients: `LimitReached`".
#[test]
fn eight_drivers() {
    with_stick(usual(), |files, _, _| async move {
        let world = files.world().clone();
        for number in 0..7 {
            Raw::new(&world, 70 + number).await.unwrap();
        }
        let full = || Some(Failure::from(Error::LimitReached));
        assert_eq!(Raw::new(&world, 80).await.err(), full());
        let notification = world.bell();
        let listen = usb_devices::Request::Listen { notification };
        assert_eq!(world.ask(80, listen).await.err(), full());
        // The file server has a place of its own, also now.
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        world.end(73);
        Raw::new(&world, 80).await.unwrap();
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
}

/// "**If the driver ends,** all its devices are gone for the server."
#[test]
fn a_driver_that_ends() {
    for is_busy in [false, true] {
        with_stick(usual(), move |files, driver, stick| async move {
            let world = files.world().clone();
            let other = Driver::new(&world, DRIVER + 1);
            if is_busy {
                let slow = Trouble::Slow(Data, 10_000);
                stick.borrow_mut().fail(READ, 0, 1, slow);
                let end = world.clone();
                world.spawn(async move {
                    end.sleep(2_000 * MS).await;
                    driver.end();
                });
                let start = world.now();
                let error = files.read_all("long name.text").await;
                assert_eq!(error, Err(DISK_FAILED));
                assert!(
                    world.now() - start < 2_100 * MS,
                    "it has waited for a dead driver"
                );
            } else {
                driver.end();
            }
            files.wait_until_gone().await;
            assert_eq!(files.look_up("Readme").await, Err(Error::NotFound));
            // Another driver, or the new one, brings the stick again.
            stick.borrow_mut().faults.clear();
            assert!(other.offer(&stick).await);
            files.find(&stick).await;
            assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        });
    }
}

/// "If a driver has not called `done` 5 seconds after the time of an order is over, the server gives
/// up this device, and ignores its driver until that calls `arrived` for another one."
#[test]
fn a_driver_that_hangs() {
    with_stick(usual(), |files, driver, stick| async move {
        let world = files.world().clone();
        driver.set_silent(true);
        let start = world.now();
        let error = files.read_all("long name.text").await;
        assert_eq!(error, Err(DISK_FAILED));
        let time = world.now() - start;
        assert!((5_000 * MS..36_000 * MS).contains(&time), "{time}");
        files.wait_until_gone().await;
        let orders = driver.orders().len();
        driver.set_silent(false);
        world.sleep(5_000 * MS).await;
        assert_eq!(
            driver.orders().len(),
            orders,
            "an order for a driver that is ignored"
        );
        assert!(driver.offer(&stick).await);
        files.find(&stick).await;
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
    });
}

/// A stick whose answers are nearly right, but never sure.
struct Liar {
    random: Random,
    disk: Vec<u8>,
    /// How seldom something is wrong.
    rest: usize,
    tag: [u8; 4],
    command: [u8; 16],
}

impl Liar {
    fn is_wrong(&mut self) -> bool {
        self.random.below(self.rest) == 0
    }

    /// Looks at what the server sends.
    fn hear(&mut self, bytes: &[u8]) {
        if bytes.len() == 31 && bytes.starts_with(b"USBC") {
            self.tag.copy_from_slice(&bytes[4..8]);
            self.command.copy_from_slice(&bytes[15..31]);
            let (first, count) = self.place();
            let is_inside = (first + count) * 512 <= self.disk.len();
            assert!(self.command[0] != WRITE || is_inside, "wrote outside");
        }
    }

    fn place(&self) -> (usize, usize) {
        let [_, _, a, b, c, d, _, high, low, ..] = self.command;
        let first = u32::from_be_bytes([a, b, c, d]);
        (first as usize, u16::from_be_bytes([high, low]).into())
    }

    /// Returns what the stick sends.
    fn answer(&mut self, size: usize) -> Vec<u8> {
        let mut bytes = vec![0; size];
        if size == 13 {
            bytes[..4].copy_from_slice(b"USBS");
            bytes[4..8].copy_from_slice(&self.tag);
        } else if self.command[0] == READ {
            let start = self.place().0 * 512;
            let rest = self.disk.get(start..).unwrap_or_default();
            let count = size.min(rest.len());
            bytes[..count].copy_from_slice(&rest[..count]);
        } else if size == 8 {
            bytes = [8_191_u32.to_be_bytes(), 512_u32.to_be_bytes()].concat();
        }
        while self.is_wrong() {
            let place = self.random.below(size);
            bytes[place] = u8::try_from(self.random.below(256)).unwrap();
        }
        bytes
    }

    async fn carry_out(&mut self, driver: &Raw, order: Order) {
        let mut moved = order.task.bytes();
        let size = usize::try_from(moved).unwrap();
        match order.task {
            Task::Send { .. } => {
                let mut bytes = vec![0; size];
                driver.buffer.read(0, &mut bytes).unwrap();
                self.hear(&bytes);
            }
            Task::Receive { .. } => {
                let bytes = self.answer(size);
                driver.buffer.write(0, &bytes).unwrap();
            }
            _ => {}
        }
        if self.is_wrong() {
            moved = self.random.below(size + 1) as u64;
        }
        let ending = if self.is_wrong() {
            [Ending::Refused, Ending::LineFailed, Ending::TookTooLong][self.random.below(3)]
        } else {
            Ending::Worked
        };
        let result = driver.done(order.number.get(), ending, moved).await;
        assert_eq!(result, Ok(()));
    }
}

/// "**Nothing that comes from a device or a driver.** The numbers of bytes can lie, and what was
/// received can be anything." The contents of this stick are also never the same twice.
#[test]
fn a_driver_that_lies() {
    let worked = Rc::new(RefCell::new(0));
    for seed in 0..150 {
        let worked = worked.clone();
        run(move |world| async move {
            let files = Files::new(&world).await;
            let driver = Raw::new(&world, DRIVER).await.unwrap();
            let mut liar = Liar {
                random: Random::new(seed),
                disk: crate::images::usual_bytes(),
                rest: [5, 20, 60][usize::try_from(seed % 3).unwrap()],
                tag: [0; 4],
                command: [0; 16],
            };
            let is_over = Rc::new(RefCell::new(false));
            let (own, over) = (world.clone(), is_over.clone());
            world.spawn(async move {
                let mut device = 0;
                let mut has_device = false;
                while !*over.borrow() {
                    if !has_device {
                        device += 1;
                        has_device = driver.arrive(device).await.unwrap();
                    }
                    match driver.next().await {
                        Some(order) if order.task == Task::Forget => has_device = false,
                        Some(order) => liar.carry_out(&driver, order).await,
                        None => own.sleep(10 * MS).await,
                    }
                }
                let _ = driver.gone(device).await;
            });
            for round in 0..25 {
                let (stick, _) = files.state().await;
                files.set_stick(stick);
                let name = format!("file {}", round % 4);
                let results = [
                    files.names("Photos").await.map(drop),
                    files.copy(&name, &pattern(900 * round, round)).await,
                    files.rename(&name, "Photos/moved").await,
                    files.read_all("Photos/moved").await.map(drop),
                    files.remove("Photos/moved", EntryKind::File).await,
                ];
                let count = results.iter().filter(|result| result.is_ok()).count();
                *worked.borrow_mut() += count;
                world.sleep(50 * MS).await;
            }
            *is_over.borrow_mut() = true;
            world.sleep(100 * MS).await;
            let good = Driver::new(&world, DRIVER + 1);
            let good = good.plug(usual());
            files.find(&good).await;
            assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        });
    }
    // Otherwise, no lie has come far.
    assert!(*worked.borrow() > 1_000, "{}", worked.borrow());
}

/// "at most 20 lines within a minute". The world checks that. Afterwards, there are lines again.
#[test]
fn a_stick_with_a_bad_contact() {
    with_stick(usual(), |files, driver, stick| async move {
        let world = files.world().clone();
        for _ in 0..60 {
            driver.pull(&stick);
            files.wait_until_gone().await;
            assert!(driver.offer(&stick).await);
            files.find(&stick).await;
            world.sleep(200 * MS).await;
        }
        assert_eq!(files.read_all("Readme").await.unwrap(), b"read me");
        world.sleep(61_000 * MS).await;
        let before = world.lines().len();
        driver.pull(&stick);
        files.wait_until_gone().await;
        world.sleep(1_000 * MS).await;
        assert!(world.lines().len() > before, "the log stays silent");
    });
}

/// The bytes of a job come and go through the buffer: what is behind them stays.
#[test]
fn the_buffer_keeps_what_does_not_belong_to_the_answer() {
    with_stick(usual(), |files, _, _| async move {
        files.put(DATA, &[7; 65_536]);
        files.put(0, b"Readme");
        let read = stick::Request::Read {
            stick: files.stick(),
            path: 6,
            position: 0,
            bytes: 65_536,
        };
        files.begin(read).await.unwrap();
        assert_eq!(files.finish().await.unwrap().first, 7);
        assert_eq!(files.take(DATA, 7), b"read me");
        // Nothing of another file or of the memory of the server.
        let rest = files.take(DATA + 7, 65_536 - 7);
        assert!(rest.iter().all(|byte| *byte == 7 || *byte == 0));
    });
}

/// Two sticks at one driver, one after the other in all orders.
#[test]
fn a_stick_that_is_pulled_out_while_it_starts() {
    for order in 0..18 {
        let stick = Rc::new(RefCell::new(usual()));
        stick.borrow_mut().pull_at = Some((order, 0));
        run(move |world| async move {
            let files = Files::new(&world).await;
            let driver = Driver::new(&world, DRIVER);
            assert!(driver.offer(&stick).await);
            world.sleep(500 * MS).await;
            if stick.borrow().is_gone {
                assert_eq!(files.state().await, (0, false));
            }
            stick.borrow_mut().pull_at = None;
            if stick.borrow().is_gone {
                assert!(driver.offer(&stick).await);
            }
            files.find(&stick).await;
            assert_eq!(files.look_up("Photos").await.unwrap().path, "Photos");
            assert_eq!(
                files.read_all("Photos/One.jpg").await,
                Ok(pattern(1_300, 4))
            );
        });
    }
}
