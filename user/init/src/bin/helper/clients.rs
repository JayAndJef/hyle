//! Clients of the example server.

use example::capitals::{self, Answer, Request};
use orders::{failure, name};
use protocol::Error;
use protocol::memory::{CHOICE_START, PAGE_SIZE};
use runtime::calls::SystemCalls;
use runtime::client::Connection;
use runtime::kernel;
use runtime::root::Mapping;

use crate::Helper;

/// How many bytes go into the buffer at once.
const PIECE: usize = 4096;

impl Helper {
    /// Connects to the example server, and opens a buffer.
    fn open_example(&mut self) -> (Connection, Mapping) {
        let example = name(example::SERVICE);
        let server = self.root.connect_later(example, &mut self.slots).unwrap();
        let buffer = server.open_buffer(&self.root, capitals::NUMBER).unwrap();
        assert_eq!(buffer.size(), 64 << 10);
        (server, buffer)
    }

    /// Sends 64 KiB of small letters to the server, and gets capitals back.
    pub fn exchange(&mut self, number: u64) {
        let (server, buffer) = self.open_example();
        let mut piece = [1; PIECE];
        for place in (0..buffer.size() as u64).step_by(PIECE) {
            buffer.read(place, &mut piece).unwrap();
            assert_eq!(piece, [0; PIECE], "a new buffer is not empty");
        }
        for round in 0..3 {
            // The letter at a place, so that each client and round has other contents.
            let letter = |place: u64| b'a' + ((place + place / 26 + number + round) % 26) as u8;
            for place in (0..buffer.size() as u64).step_by(PIECE) {
                for (byte, place) in piece.iter_mut().zip(place..) {
                    *byte = letter(place);
                }
                buffer.write(place, &piece).unwrap();
            }
            let length = buffer.size() as u64;
            let answer = server.ask(&Request::Convert { length });
            assert_eq!(answer, Ok(Answer::Convert { changed: length }));
            for place in (0..buffer.size() as u64).step_by(PIECE) {
                buffer.read(place, &mut piece).unwrap();
                for (byte, place) in piece.iter().zip(place..) {
                    assert_eq!(*byte, letter(place).to_ascii_uppercase());
                }
            }
        }
    }

    /// Has a buffer when its server ends, writes to it, and goes on with the next server.
    pub fn survive(&mut self) {
        let root = self.root;
        let (server, buffer) = self.open_example();
        let convert = Request::Convert { length: 5 };
        buffer.write(0, b"locOS").unwrap();
        assert_eq!(server.ask(&convert), Ok(Answer::Convert { changed: 3 }));
        let old = server.server().unwrap();
        let notification = root.make_notification(&mut self.slots).unwrap();
        root.listen(notification).unwrap();
        root.watch(old).unwrap();

        // `init` sends this when the server has ended.
        self.fetch();
        let before = root.usage().unwrap().used;
        // The second Page of the buffer.
        let place = PAGE_SIZE + 100;
        buffer.write(place, b"still here").unwrap();
        assert_eq!(root.usage().unwrap().used, before + 1);
        let mut page = [1; PIECE];
        buffer.read(PAGE_SIZE, &mut page).unwrap();
        assert_eq!(&page[100..110], b"still here");
        assert!(
            page[..100]
                .iter()
                .chain(&page[110..])
                .all(|byte| *byte == 0)
        );
        assert_eq!(server.ask(&convert), Err(failure(Error::Gone)));
        // The first signal can be the one from the start.
        let gone = loop {
            kernel::wait(notification).unwrap();
            if let Some(gone) = root.next_gone().unwrap() {
                break gone;
            }
        };
        assert_eq!(gone, old);
        assert_eq!(root.next_gone(), Ok(None));

        root.unmap(buffer).unwrap();
        self.slots.delete(&mut SystemCalls, server.slot());
        let (server, buffer) = self.open_example();
        assert_ne!(server.server(), Some(old));
        buffer.write(0, b"again").unwrap();
        assert_eq!(server.ask(&convert), Ok(Answer::Convert { changed: 5 }));
    }

    /// Has a buffer when its server ends, and reads from it, which ends this program too.
    pub fn read_after_end(&mut self) {
        let (_, buffer) = self.open_example();
        // `init` compares it with the address of the crash.
        assert_eq!(buffer.address().get(), CHOICE_START);
        self.fetch();
        let read = buffer.read(0, &mut [0]);
        panic!("the buffer should be gone: {read:?}");
    }
}
