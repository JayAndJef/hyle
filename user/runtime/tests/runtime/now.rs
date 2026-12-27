//! What a client does with the requests of `docs/spec/streams.md` that do not wait.

use protocol::streams::Direction;
use protocol::{Argument, Error, Failure};
use runtime::streams::Stream;

use crate::paper::{BUFFER_SIZE, with_paper};

const READ_NOW: u64 = 0x5_0016;
const WRITE_NOW: u64 = 0x5_0017;
const READY: u64 = 0x5_0018;
const LISTEN: u64 = 0x5_0019;

#[test]
fn read_now_brings_what_the_server_has() {
    with_paper(|desk| {
        let stream = Stream::new(desk.link, 9);
        let mut bytes = [b'.'; 8];
        desk.answer_with([3, 0, 0, 0], b"abcdef");
        assert_eq!(stream.read_now(&mut bytes), Ok(3));
        assert_eq!(&bytes, b"abc.....");
        desk.has_sent(READ_NOW, [9, 8, 0, 0], b"");
        // The end.
        desk.answer([0; 4]);
        assert_eq!(stream.read_now(&mut bytes), Ok(0));
        desk.take();
        // More than the buffer holds.
        let mut large = vec![0; 100_000];
        let text = vec![7; BUFFER_SIZE];
        desk.answer_with([BUFFER_SIZE as u64, 0, 0, 0], &text);
        assert_eq!(stream.read_now(&mut large), Ok(BUFFER_SIZE));
        assert_eq!(large[..BUFFER_SIZE], text);
        desk.has_sent(READ_NOW, [9, BUFFER_SIZE as u64, 0, 0], b"");
        // There is nothing to ask for.
        assert_eq!(stream.read_now(&mut []), Ok(0));
        assert!(desk.take().is_empty());
    });
}

#[test]
fn write_now_sends_one_request() {
    with_paper(|desk| {
        let stream = Stream::new(desk.link, 9);
        desk.answer([4, 0, 0, 0]);
        // Unlike `write`, it does not go on with the rest.
        assert_eq!(stream.write_now(b"abcdef"), Ok(4));
        desk.has_sent(WRITE_NOW, [9, 6, 0, 0], b"abcdef");
        let large = vec![7; 100_000];
        desk.answer([BUFFER_SIZE as u64, 0, 0, 0]);
        assert_eq!(stream.write_now(&large), Ok(BUFFER_SIZE));
        let words = [9, BUFFER_SIZE as u64, 0, 0];
        desk.has_sent(WRITE_NOW, words, &large[..BUFFER_SIZE]);
        assert_eq!(stream.write_now(b""), Ok(0));
        assert!(desk.take().is_empty());
    });
}

#[test]
fn errors_come_back_as_they_are() {
    with_paper(|desk| {
        let stream = Stream::new(desk.link, 9);
        for error in [
            Error::NotYet,
            Error::NotFound,
            Error::NotAllowed,
            Error::InvalidArgument(Argument::Word2),
        ] {
            let failure = Failure::Error(error);
            let mut bytes = *b"old";
            desk.refuse(error);
            assert_eq!(stream.read_now(&mut bytes), Err(failure));
            assert_eq!(&bytes, b"old");
            desk.refuse(error);
            assert_eq!(stream.write_now(b"x"), Err(failure));
            desk.refuse(error);
            assert_eq!(stream.ready(Direction::Read), Err(failure));
            desk.refuse(error);
            let notification = desk.notification();
            assert_eq!(desk.link.listen_to_streams(notification), Err(failure));
        }
        // More bytes than were asked for, and none taken.
        let malformed = Failure::Malformed;
        desk.answer([4, 0, 0, 0]);
        assert_eq!(stream.read_now(&mut [0; 3]), Err(malformed));
        for count in [0, 4] {
            desk.answer([count, 0, 0, 0]);
            assert_eq!(stream.write_now(b"abc"), Err(malformed));
        }
    });
}

#[test]
fn ready_says_what_the_server_says() {
    with_paper(|desk| {
        let stream = Stream::new(desk.link, 9);
        let directions = [
            (Direction::Read, 1),
            (Direction::Write, 2),
            (Direction::Both, 3),
        ];
        for (direction, asked) in directions {
            for (ready, number) in directions {
                if number & !asked != 0 {
                    continue;
                }
                desk.answer([number, 1, 0, 0]);
                assert_eq!(stream.ready(direction), Ok((Some(ready), true)));
                desk.has_sent(READY, [9, asked, 0, 0], b"");
            }
            desk.answer([0; 4]);
            assert_eq!(stream.ready(direction), Ok((None, false)));
            desk.take();
        }
    });
}

#[test]
fn listen_sends_the_notification() {
    with_paper(|desk| {
        desk.answer([0; 4]);
        let notification = desk.notification();
        assert_eq!(desk.link.listen_to_streams(notification), Ok(()));
        let requests = desk.take();
        assert_eq!(requests.len(), 1);
        assert_eq!((requests[0].label, requests[0].words), (LISTEN, [0; 4]));
        assert!(requests[0].has_capability);
    });
}
