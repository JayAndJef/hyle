//! "Reading and writing", as long as nothing goes wrong: the protocol of `disk.md`.

use protocol::disk::{self, Answer, DISK_FAILED, READ_ONLY, Request};
use protocol::{Argument, Error, Failure, TypedRequest};

use crate::driver::{Driver, Handle};
use crate::files::{Files, ask};
use crate::image::{HOME_BLOCKS, Image};
use crate::stick::*;
use crate::world::{MS, World, run};

/// A server that uses a stick, and its clients.
pub struct Served {
    pub world: World,
    pub driver: Driver,
    pub stick: Handle,
    pub files: Files,
}

/// Runs a test with a stick that the server has chosen.
pub fn serve<F>(change: impl FnOnce(&mut Stick), test: impl FnOnce(Served) -> F + 'static)
where
    F: Future<Output = ()> + 'static,
{
    serve_image(&Image::new(512), change, test);
}

pub fn serve_image<F>(
    image: &Image,
    change: impl FnOnce(&mut Stick),
    test: impl FnOnce(Served) -> F + 'static,
) where
    F: Future<Output = ()> + 'static,
{
    run(|world| {
        let driver = Driver::new(&world, 51);
        let mut stick = Stick::new(image, true, world.judge());
        change(&mut stick);
        let stick = driver.plug(stick);
        driver.look();
        async move {
            let files = Files::start(&world, &stick).await;
            test(Served {
                world,
                driver,
                stick,
                files,
            })
            .await;
        }
    });
}

#[test]
fn everything_can_be_read_and_written() {
    for sector in [512, 4096] {
        serve_image(
            &Image::new(sector),
            |_| {},
            |served| async move {
                let files = &served.files;
                assert_eq!(files.size().await, Ok((HOME_BLOCKS, true)));
                for first in (0..HOME_BLOCKS).step_by(16) {
                    let count = (HOME_BLOCKS - first).min(16);
                    files.read(first, count).await.unwrap();
                    files.write(first, count).await.unwrap();
                    files.read(first, count).await.unwrap();
                }
                files.flush().await.unwrap();
                for block in [0, 1, HOME_BLOCKS - 1] {
                    files.write(block, 1).await.unwrap();
                    files.read(block, 1).await.unwrap();
                }
                files.flush().await.unwrap();
            },
        );
    }
}

/// "If the size is no multiple of 4,096, the rest at the end is not used."
#[test]
fn the_rest_at_the_end_is_not_used() {
    for (sectors, blocks) in [(8, 1), (15, 1), (16, 2), (23, 2)] {
        let mut image = Image::new(512);
        image.home().last = image.home().first + sectors - 1;
        serve_image(
            &image,
            |_| {},
            move |served| async move {
                let files = &served.files;
                assert_eq!(files.size().await, Ok((blocks, true)));
                files.write(blocks - 1, 1).await.unwrap();
                let expected = Err(Error::InvalidArgument(Argument::Word1));
                assert_eq!(files.ask(begin(false, blocks, 1, 0)).await, expected);
                assert_eq!(files.ask(begin(true, blocks, 1, 0)).await, expected);
            },
        );
    }
}

#[test]
fn all_places_work_at_once() {
    serve(
        |_| {},
        |served| async move {
            let files = &served.files;
            for place in 0..8 {
                files.begin_write(place * 10, 10, place).await.unwrap();
            }
            files.flush().await.unwrap();
            for place in (0..8).rev() {
                assert_eq!(
                    files.ask(begin(true, 0, 1, place)).await,
                    Err(Error::AlreadyExists),
                    "`flush` does not free a place"
                );
                files.finish(place).await.unwrap();
            }
            for place in 0..8 {
                files.begin_read(place * 10, 10, place).await.unwrap();
            }
            for place in [3, 7, 0, 1, 6, 2, 5, 4] {
                files.finish(place).await.unwrap();
            }
        },
    );
}

fn begin(is_write: bool, first: u64, count: u64, place: u64) -> Request {
    if is_write {
        Request::BeginWrite {
            first,
            count,
            place,
        }
    } else {
        Request::BeginRead {
            first,
            count,
            place,
        }
    }
}

/// The errors of `begin_read` and `begin_write`, in the order of the page.
#[test]
fn a_wrong_request_reaches_nobody() {
    serve(
        |_| {},
        |served| async move {
            let files = &served.files;
            let orders = served.stick.borrow().orders;
            let argument = |argument| Err(Error::InvalidArgument(argument));
            for is_write in [false, true] {
                let end = HOME_BLOCKS;
                let cases = [
                    (0, 0, 0, argument(Argument::Word2)),
                    (0, 17, 0, argument(Argument::Word2)),
                    (0, u64::MAX, 9, argument(Argument::Word2)),
                    (0, 1, 8, argument(Argument::Word3)),
                    (0, 1, u64::MAX, argument(Argument::Word3)),
                    (end, 1, 0, argument(Argument::Word1)),
                    (end - 1, 2, 0, argument(Argument::Word1)),
                    (end - 15, 16, 0, argument(Argument::Word1)),
                    (u64::MAX, 1, 0, argument(Argument::Word1)),
                    (u64::MAX - 15, 16, 0, argument(Argument::Word1)),
                    (1 << 61, 1, 0, argument(Argument::Word1)),
                    ((1 << 61) + 1, 1, 0, argument(Argument::Word1)),
                    (1 << 52, 1, 0, argument(Argument::Word1)),
                    (1 << 29, 1, 0, argument(Argument::Word1)),
                    // From here on, it would be the partition behind this one.
                    (end + 1, 1, 7, argument(Argument::Word1)),
                ];
                for (first, count, place, expected) in cases {
                    let answer = files.ask(begin(is_write, first, count, place)).await;
                    assert_eq!(answer, expected, "{first} {count} {place}");
                    // "After each of them, the place is as it was before."
                    let answer = files.ask(Request::Finish { place: place % 8 }).await;
                    assert_eq!(answer, Err(Error::NotFound));
                }
            }
            assert_eq!(
                files.ask(Request::Finish { place: 8 }).await,
                argument(Argument::Word1)
            );
            assert_eq!(served.stick.borrow().orders, orders);
            // A taken place counts before a wrong block, and a wrong number before a taken place.
            files.begin_read(0, 1, 2).await.unwrap();
            assert_eq!(
                files.ask(begin(true, end_of_all(), 1, 2)).await,
                Err(Error::AlreadyExists)
            );
            assert_eq!(
                files.ask(begin(true, 0, 17, 2)).await,
                argument(Argument::Word2)
            );
            files.finish(2).await.unwrap();
        },
    );
}

fn end_of_all() -> u64 {
    1 << 40
}

#[test]
fn a_program_without_a_buffer_gets_nothing() {
    serve(
        |_| {},
        |served| async move {
            let world = &served.world;
            let requests = [
                begin(false, 0, 0, 9),
                begin(true, 0, 1, 0),
                Request::Finish { place: 9 },
                Request::Flush,
            ];
            for request in requests {
                assert_eq!(
                    ask(world, 61, request).await,
                    Err(Error::NotAllowed),
                    "{request:?}"
                );
            }
            assert!(matches!(
                ask(world, 61, Request::Describe).await,
                Ok(Answer::Describe { version }) if version.get() == 2
            ));
            // "The server has room for one client."
            assert_eq!(
                ask(world, 61, Request::Buffer).await,
                Err(Error::LimitReached)
            );
            // "Asking again returns the same number."
            let first = served.files.ask(Request::Buffer).await.unwrap();
            assert_eq!(served.files.ask(Request::Buffer).await.unwrap(), first);
            served.files.assert_works().await;
        },
    );
}

#[test]
fn unknown_operations_and_unused_words_are_refused() {
    serve(
        |_| {},
        |served| async move {
            let world = &served.world;
            for label in [
                0xd_0002,
                0xd_0011,
                0xd_0012,
                0xd_0017,
                0x10_0000,
                0,
                1 << 32,
                u64::MAX,
            ] {
                let mut message = Request::Flush.encode();
                message.label = label;
                let answer = world.call_raw(60, message).await;
                assert_eq!(
                    Error::decode(&answer),
                    Some(Error::UnknownOperation),
                    "{label:#x}"
                );
            }
            let unused = |request: Request, words: &[usize]| {
                let words: Vec<usize> = words.to_vec();
                async move {
                    for word in words {
                        let mut message = request.encode();
                        message.words[word] = 1;
                        let answer = world.call_raw(60, message).await;
                        let expected = Error::InvalidArgument(Argument::Unused);
                        assert_eq!(Error::decode(&answer), Some(expected), "{request:?} {word}");
                    }
                }
            };
            for request in [
                Request::Describe,
                Request::Buffer,
                Request::Size,
                Request::Flush,
            ] {
                unused(request, &[0, 1, 2, 3]).await;
            }
            unused(begin(true, 0, 1, 0), &[3]).await;
            unused(begin(false, 0, 1, 0), &[3]).await;
            unused(Request::Finish { place: 0 }, &[1, 2, 3]).await;
            assert_eq!(served.stick.borrow().count(WRITE), 0);
            served.files.assert_works().await;
        },
    );
}

/// "`size` says that it cannot be written if the disk reports it as protected."
#[test]
fn a_protected_stick_can_only_be_read() {
    let change = |stick: &mut Stick| {
        stick.says_protected = true;
        stick.is_protected = true;
    };
    serve(change, |served| async move {
        let files = &served.files;
        assert_eq!(files.size().await, Ok((HOME_BLOCKS, false)));
        assert_eq!(files.begin_write(0, 1, 0).await, Err(READ_ONLY));
        // A block behind the end counts before that.
        let expected = Err(Error::InvalidArgument(Argument::Word1));
        assert_eq!(files.ask(begin(true, HOME_BLOCKS, 1, 0)).await, expected);
        files.read(0, 16).await.unwrap();
        files.flush().await.unwrap();
        assert_eq!(served.stick.borrow().count(WRITE), 0);
    });
}

/// "If MODE SENSE fails, the stick counts as writable." And a stick can say wrong numbers for
/// INQUIRY.
#[test]
fn small_faults_do_not_matter() {
    let changes: [fn(&mut Stick); 6] = [
        |stick| stick.has_modes = false,
        |stick| stick.counts_wrong = true,
        |stick| stick.refuses_missing = true,
        |stick| {
            stick.has_modes = false;
            stick.refuses_missing = true;
        },
        |stick| stick.fail(WRITE, 0, 100, Trouble::RefuseStatus(1)),
        |stick| stick.fail(READ, 0, 100, Trouble::RefuseStatus(1)),
    ];
    for change in changes {
        serve(change, |served| async move {
            assert_eq!(served.files.size().await, Ok((HOME_BLOCKS, true)));
            served.files.assert_works().await;
            assert!(served.stick.borrow().resets.is_empty());
        });
    }
}

/// A client that ends has begun something. "What a client has begun goes on after its end."
#[test]
fn a_new_client_waits_for_the_writes_of_the_old_one() {
    serve(
        |stick| stick.pace = 50,
        |served| async move {
            let Served {
                world,
                stick,
                files,
                ..
            } = served;
            for place in 0..4 {
                files.begin_write(place * 16, 16, place).await.unwrap();
            }
            world.end(60);
            let begun = world.now();
            let new = Files::connect(&world, 61, &stick).await.unwrap();
            assert!(world.now() - begun > 500 * MS, "it has not waited");
            assert_eq!(stick.borrow().count(WRITE), 4, "a write got lost");
            // "All places are free."
            for place in 0..8 {
                assert_eq!(
                    new.ask(Request::Finish { place }).await,
                    Err(Error::NotFound)
                );
            }
            // An old write must not come after a new one.
            new.write(0, 16).await.unwrap();
            new.flush().await.unwrap();
            new.read(0, 16).await.unwrap();
            world.sleep(1_000).await;
            assert_eq!(stick.borrow().count(WRITE), 5);
        },
    );
}

/// "If a write of the old one has failed, the first `flush` of the new one fails."
#[test]
fn a_new_client_hears_of_a_write_that_has_failed() {
    let change = |stick: &mut Stick| stick.fail(WRITE, 1, 1, Trouble::Fail((3, 0x0c)));
    for waits in [0, 100] {
        serve(change, move |served| async move {
            let Served {
                world,
                stick,
                files,
                ..
            } = served;
            files.write(0, 1).await.unwrap();
            files.begin_write(1, 1, 0).await.unwrap();
            world.sleep(waits).await;
            world.end(60);
            let new = Files::connect(&world, 61, &stick).await.unwrap();
            assert_eq!(new.flush().await, Err(DISK_FAILED));
            new.assert_works().await;
        });
    }
}

/// While a new client waits, a third one gets no place, and everybody gets an answer.
#[test]
fn several_new_clients_do_not_block_the_server() {
    serve(
        |stick| stick.pace = 100,
        |served| async move {
            let Served {
                world,
                stick,
                files,
                ..
            } = served;
            files.begin_write(0, 16, 0).await.unwrap();
            world.end(60);
            let (other, handle) = (world.clone(), stick.clone());
            world.spawn(async move {
                let new = Files::connect(&other, 61, &handle).await.unwrap();
                new.assert_works().await;
                other.end(61);
            });
            world.sleep(10).await;
            let since = world.now();
            assert!(ask(&world, 62, Request::Describe).await.is_ok());
            assert_eq!(
                ask(&world, 62, Request::Buffer).await,
                Err(Error::LimitReached)
            );
            assert!(world.now() < since + 5 * MS);
            world.sleep(5_000).await;
            let last = Files::connect(&world, 62, &stick).await.unwrap();
            last.assert_works().await;
        },
    );
}

/// The one that waits for the buffer ends too.
#[test]
fn a_new_client_can_end_while_it_waits() {
    serve(
        |stick| stick.pace = 100,
        |served| async move {
            let Served {
                world,
                stick,
                files,
                ..
            } = served;
            files.begin_write(0, 16, 0).await.unwrap();
            world.end(60);
            let other = world.clone();
            world.spawn(async move {
                let _ = other.ask(61, Request::Buffer).await;
                panic!("a program that has ended gets an answer");
            });
            world.sleep(10).await;
            world.end(61);
            let new = Files::connect(&world, 62, &stick).await.unwrap();
            new.assert_works().await;
        },
    );
}

/// "A server keeps at most one request for each program. It answers the first one with `Gone`."
#[test]
fn a_second_request_of_the_same_program_ends_the_first() {
    serve(
        |stick| stick.pace = 100,
        |served| async move {
            let world = served.world.clone();
            for first in [Request::Flush, Request::Finish { place: 0 }] {
                if served.files.is_free(0) {
                    served.files.begin_write(0, 1, 0).await.unwrap();
                }
                let other = world.clone();
                world.spawn(async move {
                    let answer = other.ask(60, first).await;
                    assert_eq!(answer, Err(Failure::Error(Error::Gone)));
                    assert!(other.now() < 100_000 * MS);
                });
                world.sleep(10).await;
                assert!(served.files.ask(Request::Describe).await.is_ok());
            }
            served.files.finish(0).await.unwrap();
            served.files.assert_works().await;
        },
    );
}

/// Nobody waits for the answers to these, and the server lives on.
#[test]
fn messages_from_send_do_no_harm() {
    serve(
        |stick| stick.pace = 10,
        |served| async move {
            let world = &served.world;
            served.files.begin_write(0, 1, 0).await.unwrap();
            for request in [
                Request::Describe,
                Request::Size,
                Request::Finish { place: 5 },
            ] {
                for _ in 0..20 {
                    world.send_raw(60, request.encode());
                    world.send_raw(62, request.encode());
                }
            }
            world.sleep(1).await;
            served.files.finish(0).await.unwrap();
            served.files.assert_works().await;
        },
    );
}

/// The root program gives nobody a badge like this.
#[test]
fn a_strange_badge_is_refused() {
    serve(
        |_| {},
        |served| async move {
            for badge in [0, 1 << 48, (1 << 48) + 60, 1 << 63] {
                let answer = served.world.call_raw(badge, Request::Size.encode()).await;
                assert_eq!(
                    Error::decode(&answer),
                    Some(Error::NotAllowed),
                    "{badge:#x}"
                );
            }
            served.files.assert_works().await;
        },
    );
}

/// Requests with the numbers of the other protocol, from a program that speaks only one.
#[test]
fn a_driver_cannot_write_blocks() {
    serve(
        |_| {},
        |served| async move {
            let driver = served.driver.number();
            let writes = served.stick.borrow().count(WRITE);
            for request in [begin(true, 0, 1, 0), begin(false, 0, 1, 0), Request::Flush] {
                let answer = ask(&served.world, driver, request).await;
                assert_eq!(answer, Err(Error::NotAllowed), "{request:?}");
            }
            assert_eq!(served.stick.borrow().count(WRITE), writes);
            served.files.assert_works().await;
            assert_eq!(disk::PLACES, 8);
        },
    );
}
