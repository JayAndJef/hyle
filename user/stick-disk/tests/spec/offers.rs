//! Protocol 15 at the name `usb-disks`: every operation and every error.

use protocol::usb_devices::{Answer, Request};
use protocol::{Argument, Error, Failure, TypedRequest};

use crate::driver::Driver;
use crate::finding::{home, photos};
use crate::stick::WRITE;
use crate::world::{MS, World, boot_disk, run_with};

const UNUSED: Error = Error::InvalidArgument(Argument::Unused);

async fn refuses(world: &World, client: u64, request: Request, words: [u64; 4], error: Error) {
    let mut message = request.encode();
    message.words = words;
    let answer = world.call_raw(client, message).await;
    assert_eq!(
        Error::decode(&answer),
        Some(error),
        "{request:?} with {words:x?}"
    );
}

/// Runs a test while the server still looks for a stick: driver 51 has not looked.
fn search<F>(test: impl FnOnce(World) -> F)
where
    F: Future<Output = ()> + 'static,
{
    let over = run_with(boot_disk(), 2, test);
    assert_eq!(over.end, None, "{:#?}", over.world.lines());
}

async fn listen(world: &World, client: u64) {
    let notification = world.bell();
    let answer = world.ask(client, Request::Listen { notification }).await;
    assert_eq!(answer, Ok(Answer::Listen));
    // "The server signals once at the start."
    assert_eq!(world.signals(notification), 1);
}

#[test]
fn it_describes_itself() {
    search(|world| async move {
        let answer = world.ask(51, Request::Describe).await;
        assert!(matches!(answer, Ok(Answer::Describe { version }) if version.get() == 2));
        for label in [0xf_0002, 0xf_000f, 0xf_0016, 0x10_0000] {
            let mut message = Request::Next.encode();
            message.label = label;
            let answer = world.call_raw(51, message).await;
            assert_eq!(
                Error::decode(&answer),
                Some(Error::UnknownOperation),
                "{label:#x}"
            );
        }
    });
}

#[test]
fn words_that_are_not_used_must_be_zero() {
    search(|world| async move {
        world.ask(51, Request::Buffer).await.unwrap();
        listen(&world, 51).await;
        let notification = world.bell();
        for request in [
            Request::Describe,
            Request::Buffer,
            Request::Next,
            Request::Looked,
            Request::Listen { notification },
        ] {
            for word in 0..4 {
                let mut words = [0; 4];
                words[word] = 1;
                refuses(&world, 51, request, words, UNUSED).await;
            }
        }
        for words in [[1, 0, 1, 0], [1, 0, 0, 1], [0, 0, 1, 0]] {
            let request = Request::Arrived {
                device: 1,
                maker: 0,
                model: 0,
            };
            refuses(&world, 51, request, words, UNUSED).await;
        }
        let gone = Request::Gone { device: 1 };
        refuses(&world, 51, gone, [1, 1, 0, 0], UNUSED).await;
    });
}

#[test]
fn the_errors_of_arrived_come_in_order() {
    search(|world| async move {
        let request = Request::Arrived {
            device: 1,
            maker: 0x0781,
            model: 0x5567,
        };
        let word = Error::InvalidArgument;
        let refused = |words, error| refuses(&world, 51, request, words, error);
        refused([0, 1 << 32, 0, 0], word(Argument::Word1)).await;
        refused([1 << 48, 0, 0, 0], word(Argument::Word1)).await;
        refused([1, 1 << 32, 0, 0], word(Argument::Word2)).await;
        // Without a buffer and `listen`, with only one of the two, and with both.
        refused([1, 0, 0, 0], Error::NotAllowed).await;
        listen(&world, 51).await;
        refused([1, 0, 0, 0], Error::NotAllowed).await;
        world.ask(51, Request::Buffer).await.unwrap();
        let answer = world.ask(51, request).await;
        assert_eq!(answer, Ok(Answer::Arrived { is_wanted: true }));
        refused([1, 0, 0, 0], Error::AlreadyExists).await;
        world.ask(52, Request::Buffer).await.unwrap();
        refuses(&world, 52, request, [1, 0, 0, 0], Error::NotAllowed).await;
        listen(&world, 52).await;
        // The same number at another driver is another device.
        let answer = world.ask(52, request).await;
        assert_eq!(answer, Ok(Answer::Arrived { is_wanted: true }));
        let highest = Request::Arrived {
            device: (1 << 48) - 1,
            maker: 0xffff,
            model: 0xffff,
        };
        let answer = world.ask(52, highest).await;
        assert_eq!(answer, Ok(Answer::Arrived { is_wanted: true }));
    });
}

#[test]
fn a_device_can_go_only_once() {
    search(|world| async move {
        world.ask(51, Request::Buffer).await.unwrap();
        listen(&world, 51).await;
        let gone = Request::Gone { device: 7 };
        let not_found = Err(Failure::Error(Error::NotFound));
        assert_eq!(world.ask(51, gone).await, not_found);
        let request = Request::Arrived {
            device: 7,
            maker: 1,
            model: 2,
        };
        world.ask(51, request).await.unwrap();
        assert_eq!(world.ask(52, gone).await, not_found);
        assert_eq!(world.ask(51, gone).await, Ok(Answer::Gone));
        assert_eq!(world.ask(51, gone).await, not_found);
        // An order for it has ended too.
        assert_eq!(world.ask(51, Request::Next).await, Ok(Answer::Next(None)));
    });
}

#[test]
fn next_and_done_check_their_caller() {
    search(|world| async move {
        let not_allowed = Err(Failure::Error(Error::NotAllowed));
        assert_eq!(world.ask(51, Request::Next).await, not_allowed);
        world.ask(51, Request::Buffer).await.unwrap();
        assert_eq!(world.ask(51, Request::Next).await, Ok(Answer::Next(None)));
        listen(&world, 51).await;
        world.ask(52, Request::Buffer).await.unwrap();
        listen(&world, 52).await;
        let request = Request::Arrived {
            device: 1,
            maker: 1,
            model: 2,
        };
        world.ask(51, request).await.unwrap();
        world.settle().await;
        let Ok(Answer::Next(Some(order))) = world.ask(51, Request::Next).await else {
            panic!("no order");
        };
        // The other driver hears nothing of it, and cannot end it.
        assert_eq!(world.ask(52, Request::Next).await, Ok(Answer::Next(None)));
        let number = order.number.get();
        let done = Request::Done {
            order: number,
            ending: protocol::usb_devices::Ending::Worked,
            bytes: 0,
        };
        refuses(&world, 52, done, [number, 0, 0, 0], Error::NotFound).await;
        let word = Error::InvalidArgument;
        let many = order.task.bytes() + 1;
        for (words, error) in [
            ([number, 4, many, 0], word(Argument::Word2)),
            ([number, 0, many, 0], word(Argument::Word3)),
            ([number, 0, u64::MAX, 0], word(Argument::Word3)),
            ([number, 0, 0, 1], UNUSED),
            ([number + 1, 0, 0, 0], Error::NotFound),
            ([0, 0, 0, 0], Error::NotFound),
        ] {
            refuses(&world, 51, done, words, error).await;
        }
        let answer = world.ask(51, Request::Next).await;
        assert_eq!(answer, Ok(Answer::Next(Some(order))));
    });
}

#[test]
fn listen_wants_a_notification() {
    search(|world| async move {
        let capability = Err(Failure::Error(Error::InvalidArgument(Argument::Capability)));
        let mut message = Request::Listen {
            notification: world.bell(),
        }
        .encode();
        message.capability = None;
        let answer = world.call_raw(51, message).await;
        assert_eq!(
            Error::decode(&answer),
            Some(Error::InvalidArgument(Argument::Capability))
        );
        let notification = world.object();
        assert_eq!(
            world.ask(51, Request::Listen { notification }).await,
            capability
        );
        listen(&world, 51).await;
        // Again is no error, and an older one stays if the new one is wrong.
        listen(&world, 51).await;
        assert_eq!(
            world.ask(51, Request::Listen { notification }).await,
            capability
        );
    });
}

#[test]
fn there_is_room_for_eight_drivers() {
    search(|world| async move {
        for client in 51..59 {
            listen(&world, client).await;
        }
        let notification = world.bell();
        let answer = world.ask(59, Request::Listen { notification }).await;
        assert_eq!(answer, Err(Failure::Error(Error::LimitReached)));
    });
}

#[test]
fn looked_counts_once_for_each_driver() {
    let over = run_with(boot_disk(), 2, |world| {
        let first = Driver::new(&world, 51);
        let stick = first.plug(home(world.judge()));
        async move {
            world.sleep(100).await;
            let not_allowed = Err(Failure::Error(Error::NotAllowed));
            assert_eq!(world.ask(52, Request::Looked).await, not_allowed);
            first.look();
            world.sleep(100).await;
            for _ in 0..3 {
                let answer = world.ask(51, Request::Looked).await;
                assert_eq!(answer, Err(Failure::Error(Error::AlreadyExists)));
            }
            world.sleep(100).await;
            assert_eq!(world.judge().offered(), None, "one driver counts twice");
            assert_eq!(world.ask(52, Request::Looked).await, not_allowed);
            listen(&world, 52).await;
            world.judge().looked();
            // It needs no buffer for that.
            assert_eq!(world.ask(52, Request::Looked).await, Ok(Answer::Looked));
            world.offered().await;
            let answer = world.ask(51, Request::Looked).await;
            assert_eq!(answer, Err(Failure::Error(Error::AlreadyExists)));
            assert_eq!(stick.borrow().count(WRITE), 0);
        }
    });
    assert_eq!(over.end, None);
}

/// "A driver that cannot use its controller connects to `usb-disks` too, and calls `looked` before
/// it ends."
#[test]
fn a_driver_can_end_after_it_has_looked() {
    let over = run_with(boot_disk(), 2, |world| {
        let broken = Driver::new(&world, 52);
        broken.look();
        async move {
            world.sleep(100).await;
            broken.end();
            world.sleep(100).await;
            let driver = Driver::new(&world, 51);
            driver.plug(photos(world.judge()));
            driver.plug(home(world.judge()));
            driver.look();
            world.offered().await;
        }
    });
    assert_eq!(over.end, None);
}

/// Somebody who asks for blocks before there is a disk. Nothing may be written, and the search goes
/// on.
#[test]
fn blocks_before_the_decision() {
    use protocol::disk;
    let over = run_with(boot_disk(), 2, |world| {
        let first = Driver::new(&world, 51);
        let mut stick = home(world.judge());
        stick.pace = 50;
        let stick = first.plug(stick);
        first.look();
        let other = world.clone();
        world.spawn(async move {
            // The page does not say what the answer is, and nobody can connect yet.
            let _ = other.ask(60, disk::Request::Buffer).await;
            let request = disk::Request::BeginWrite {
                first: 0,
                count: 1,
                place: 0,
            };
            let answer = other.ask(60, request).await;
            assert!(answer.is_err(), "a write begins before the decision");
            let _ = other.ask(60, disk::Request::Flush).await;
        });
        async move {
            world.sleep(3_000).await;
            assert_eq!(stick.borrow().count(WRITE), 0);
            let second = Driver::new(&world, 52);
            second.look();
            world.offered().await;
            assert!(world.now() < 5_000 * MS);
        }
    });
    assert_eq!(over.end, None);
}
