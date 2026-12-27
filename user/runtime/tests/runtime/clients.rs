//! What a server keeps for its clients, and their buffers.
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use core::num::NonZeroU16;

use protocol::common::{self, BUFFER, FIRST_OWN};
use protocol::memory::{self, Pages};
use protocol::programs::{Permission, Priority};
use protocol::{Error, Failure, Message, TypedAnswer, TypedRequest};
use runtime::client::Connection;
use runtime::clients::Clients;
use runtime::either::Either;
use runtime::root::{Root, RootCalls};
use runtime::server::{Call, Context, Outcome, Server};
use runtime::stand_in::StandIn;
use runtime::stand_in::root::RootStandIn;

use crate::common::{name, number};

const NUMBER: NonZeroU16 = NonZeroU16::new(40_000).unwrap();
/// The number of the server as a program.
const SERVER: u64 = 7;
const PAGES: Pages = Pages::new(2).unwrap();

/// A server that keeps a number for each client, and adds up what is in the buffer.
struct Keeper<C: RootCalls> {
    clients: Clients<u64, 2, C>,
    ended: Vec<(u64, u64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Buffer,
    /// Keeps the number. The answer is the one before it.
    Keep(u64),
    /// Adds up so many bytes from the start of the buffer.
    Sum(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Buffer(common::Buffer),
    Number(u64),
}

impl TypedRequest for Request {
    type Answer = Answer;

    fn encode(&self) -> Message {
        let (operation, word) = match *self {
            Self::Buffer => (BUFFER, 0),
            Self::Keep(number) => (FIRST_OWN, number),
            Self::Sum(length) => (FIRST_OWN + 1, length),
        };
        Message::request(NUMBER, operation, [word, 0, 0, 0])
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        let operation = message.operation(NUMBER)?;
        let [word] = message.arguments()?;
        match operation {
            BUFFER => Ok(Self::Buffer),
            FIRST_OWN => Ok(Self::Keep(word)),
            17 => Ok(Self::Sum(word)),
            _ => Err(Error::UnknownOperation),
        }
    }
}

impl TypedAnswer for Answer {
    type Request = Request;

    fn encode(&self) -> Message {
        match *self {
            Self::Buffer(buffer) => buffer.encode(),
            Self::Number(number) => Message::success([number, 0, 0, 0]),
        }
    }

    fn decode(request: &Request, message: &Message) -> Result<Self, Failure> {
        match request {
            Request::Buffer => common::Buffer::decode(message).map(Self::Buffer),
            _ => message.results().map(|[number]| Self::Number(number)),
        }
    }
}

impl<C: RootCalls> Server for Keeper<C> {
    type Request = Request;

    fn request(
        &mut self,
        request: Request,
        call: &mut Call<'_, Request>,
    ) -> Result<Outcome<Answer>, Error> {
        let client = call.client();
        let answer = match request {
            Request::Buffer => Answer::Buffer(self.clients.open_buffer(client, PAGES)?),
            Request::Keep(number) => {
                let kept = self.clients.find_or_add(client)?;
                Answer::Number(std::mem::replace(kept, number))
            }
            Request::Sum(length) => {
                let mut copy = vec![0; usize::try_from(length).unwrap()];
                let buffer = self.clients.buffer(client)?;
                buffer.read(0, &mut copy).map_err(|_| Error::NotFound)?;
                Answer::Number(copy.into_iter().map(u64::from).sum())
            }
        };
        Ok(Outcome::Answer(answer))
    }

    fn signal(&mut self, _bits: u64, _context: &mut Context<'_, Request>) {
        self.clients
            .forget_ended(|client, number| self.ended.push((client.get(), number)));
    }
}

/// Starts the server as a client of the root program.
fn keeper(root: &StandIn<RootStandIn>) -> StandIn<Keeper<impl RootCalls + '_>> {
    let notification = root.notification();
    let clients = Clients::new(Root::with_calls(root.client(SERVER)), notification).unwrap();
    // The signal at the start.
    assert_eq!(root.signals(notification), 1);
    StandIn::new(Keeper {
        clients,
        ended: Vec::new(),
    })
}

/// The requests of the server, without its `listen`.
fn asked(root: &StandIn<RootStandIn>) -> Vec<String> {
    let server = root.server();
    let requests = server.requests().iter();
    requests
        .filter(|(client, _)| client.get() == SERVER)
        .skip(1)
        .map(|(_, request)| {
            let text = match request {
                Either::First(request) => format!("{request:?}"),
                Either::Second(request) => format!("{request:?}"),
            };
            text.split(' ').next().unwrap().to_owned()
        })
        .collect()
}

const fn refused(error: Error) -> Result<Answer, Failure> {
    Err(Failure::Error(error))
}

#[test]
fn it_asks_to_be_told_before_it_keeps_anything() {
    let root = StandIn::root();
    let server = keeper(&root);
    let client = server.client(12);
    assert_eq!(client.ask(Request::Keep(5)), Ok(Answer::Number(0)));
    assert_eq!(asked(&root), ["Watch"]);
    // Once is enough.
    assert_eq!(client.ask(Request::Keep(6)), Ok(Answer::Number(5)));
    assert!(matches!(client.ask(Request::Buffer), Ok(Answer::Buffer(_))));
    assert_eq!(asked(&root), ["Watch", "Map", "Share"]);
}

#[test]
fn it_keeps_nothing_for_a_client_that_has_ended() {
    let root = StandIn::root();
    let server = keeper(&root);
    root.end(12);
    let client = server.client(12);
    assert_eq!(client.ask(Request::Keep(5)), refused(Error::Gone));
    assert_eq!(client.ask(Request::Buffer), refused(Error::Gone));
    assert_eq!(asked(&root), ["Watch", "Watch"]);
    // Both places are still free.
    for client in [13, 14] {
        let answer = server.client(client).ask(Request::Keep(5));
        assert_eq!(answer, Ok(Answer::Number(0)));
    }
}

#[test]
fn it_forgets_a_client_that_ends() {
    let root = StandIn::root();
    let server = keeper(&root);
    for client in [12, 13] {
        let client = server.client(client);
        client.ask(Request::Keep(5)).unwrap();
        client.ask(Request::Buffer).unwrap();
    }
    let used = || Root::with_calls(root.client(SERVER)).usage().unwrap().used;
    assert_eq!(used(), 80 + 4);
    let third = server.client(14);
    // Without a place, the root program is not asked.
    let before = asked(&root).len();
    assert_eq!(third.ask(Request::Keep(1)), refused(Error::LimitReached));
    assert_eq!(third.ask(Request::Buffer), refused(Error::LimitReached));
    assert_eq!(asked(&root).len(), before);

    root.end(12);
    server.signal(1);
    assert_eq!(server.server().ended, [(12, 5)]);
    assert_eq!(used(), 80 + 2);
    // Its request arrives late, and does not take the place again.
    let late = server.client(12).ask(Request::Keep(1));
    assert_eq!(late, refused(Error::Gone));
    assert_eq!(third.ask(Request::Keep(1)), Ok(Answer::Number(0)));
    // The other client has not lost anything, also after a signal without a reason.
    server.signal(1);
    let kept = server.client(13).ask(Request::Keep(1));
    assert_eq!(kept, Ok(Answer::Number(5)));
    assert_eq!(server.server().ended, [(12, 5)]);
}

#[test]
fn client_and_server_use_one_buffer() {
    let root = StandIn::root();
    let server = keeper(&root);
    let mine = Root::with_calls(root.client(12));
    let connection = Connection::with_calls(server.client(12), abi::SlotName::own(9), None);
    assert_eq!(connection.ask(&Request::Sum(1)), refused(Error::NotAllowed));

    let buffer = connection.open_buffer(&mine, NUMBER).unwrap();
    assert_eq!((buffer.pages(), buffer.size()), (2, 8192));
    let mut first = [1; 8192];
    buffer.read(0, &mut first).unwrap();
    assert_eq!(first, [0; 8192]);
    buffer.write(0, &[1; 8192]).unwrap();
    let sum = |length| connection.ask(&Request::Sum(length));
    assert_eq!(sum(8192), Ok(Answer::Number(8192)));
    assert_eq!(sum(8193), refused(Error::NotFound));

    // Asking again returns the same buffer, which can be unmapped and mapped again.
    let again = connection.open_buffer(&mine, NUMBER);
    assert_eq!(again.unwrap_err(), Error::AlreadyExists.into());
    mine.unmap(buffer).unwrap();
    let buffer = connection.open_buffer(&mine, NUMBER).unwrap();
    let mut byte = [0];
    buffer.read(8191, &mut byte).unwrap();
    assert_eq!(byte, [1]);
}

#[test]
fn no_client_sees_the_buffer_of_another_one() {
    let root = StandIn::root();
    let server = keeper(&root);
    for client in [12, 13, 14, 15] {
        let mine = Root::with_calls(root.client(client));
        let calls = server.client(client);
        let connection = Connection::with_calls(calls, abi::SlotName::own(9), None);
        let buffer = connection.open_buffer(&mine, NUMBER).unwrap();
        let mut all = [1; 8192];
        buffer.read(0, &mut all).unwrap();
        assert_eq!(all, [0; 8192], "client {client}");
        buffer.write(0, &[0xff; 8192]).unwrap();
        root.end(client);
        server.signal(1);
    }
}

#[test]
fn if_a_buffer_cannot_be_made_nothing_is_left() {
    // `watch` comes first, then `map`, and then `share`.
    for (requests, error, expected) in [
        (0, Error::LimitReached, Error::LimitReached),
        (0, Error::NotFound, Error::Gone),
        (1, Error::LimitReached, Error::LimitReached),
        (1, Error::OutOfMemory, Error::LimitReached),
        (2, Error::LimitReached, Error::LimitReached),
        (2, Error::NotFound, Error::Gone),
    ] {
        let root = StandIn::root();
        let server = keeper(&root);
        root.server().refuse_after(requests, error);
        let answer = server.client(12).ask(Request::Buffer);
        assert_eq!(answer, refused(expected), "request {requests}: {error:?}");
        let usage = Root::with_calls(root.client(SERVER)).usage().unwrap();
        assert_eq!(usage.used, 80);
        for client in [13, 14] {
            let answer = server.client(client).ask(Request::Buffer);
            assert!(answer.is_ok(), "a place is lost");
        }
    }
}

#[test]
fn a_client_that_is_known_keeps_its_number_if_there_is_no_buffer() {
    let root = StandIn::root();
    let server = keeper(&root);
    let client = server.client(12);
    client.ask(Request::Keep(5)).unwrap();
    root.server().refuse_after(0, Error::OutOfMemory);
    assert_eq!(client.ask(Request::Buffer), refused(Error::LimitReached));
    assert_eq!(client.ask(Request::Keep(6)), Ok(Answer::Number(5)));
}

#[test]
fn a_buffer_that_nobody_may_write_to_is_refused() {
    /// Shares its Pages only for reading.
    struct Miser<C: RootCalls>(Root<C>);

    impl<C: RootCalls> Server for Miser<C> {
        type Request = Request;

        fn request(
            &mut self,
            _: Request,
            call: &mut Call<'_, Request>,
        ) -> Result<Outcome<Answer>, Error> {
            use protocol::memory::{Access, SharedAccess};
            let mapping = self.0.map(1, Access::ReadWrite).unwrap();
            let share = self.0.share(&mapping, SharedAccess::Read, call.client());
            let number = share.unwrap();
            let answer = common::Buffer { number, pages: 1 };
            Ok(Outcome::Answer(Answer::Buffer(answer)))
        }
    }

    let root = StandIn::root();
    let server = StandIn::new(Miser(Root::with_calls(root.client(SERVER))));
    let mine = Root::with_calls(root.client(12));
    let connection = Connection::with_calls(server.client(12), abi::SlotName::own(9), None);
    let buffer = connection.open_buffer(&mine, NUMBER);
    assert_eq!(buffer.unwrap_err(), Failure::Malformed);
    // It is not mapped any more.
    let last = root.server().requests().last().copied();
    let unmap = |(_, request)| matches!(request, Either::First(memory::Request::Unmap { .. }));
    assert!(last.is_some_and(unmap));
}

#[test]
fn a_place_can_be_free_again_before_the_client_ends() {
    let root = StandIn::root();
    let notification = root.notification();
    let runtime = Root::with_calls(root.client(SERVER));
    let mut clients: Clients<u64, 2, _> = Clients::new(runtime, notification).unwrap();
    let [first, second, third] = [12, 13, 14].map(crate::common::number);
    *clients.find_or_add(first).unwrap() = 5;
    *clients.find_or_add(second).unwrap() = 6;
    assert_eq!(clients.find_or_add(third), Err(Error::LimitReached));
    let all: Vec<_> = clients
        .iter_mut()
        .map(|(client, kept)| (client, *kept))
        .collect();
    assert_eq!(all, [(first, 5), (second, 6)]);

    assert_eq!(clients.forget(first), Some(5));
    assert_eq!(clients.forget(first), None);
    assert_eq!(
        root.server().watched(crate::common::number(SERVER)).len(),
        1
    );
    assert_eq!(clients.find_or_add(third), Ok(&mut 0));
    // One with a buffer stays.
    clients.open_buffer(second, PAGES).unwrap();
    assert_eq!(clients.forget(second), None);
    assert_eq!(clients.find(second), Some(&mut 6));
}

#[test]
fn a_server_learns_which_names_a_client_may_use() {
    let root = StandIn::root();
    let [open, closed] = ["network", "network-listen"].map(name);
    let offers = [open, closed].map(|name| (name, Permission::Offer));
    root.server().allow_only(number(SERVER), &offers);
    let connects = [(open, Permission::Connect)];
    root.server().allow_only(number(12), &connects);
    let clients = Root::with_calls(root.client(SERVER));
    let clients = Clients::<(), 4, _>::new(clients, root.notification()).unwrap();
    assert_eq!(clients.may_connect(number(12), open), Ok(true));
    assert_eq!(clients.may_connect(number(12), closed), Ok(false));
    let answer = clients.may_connect(number(12), name("log"));
    assert_eq!(answer, Err(Error::NotAllowed));
    root.end(12);
    let answer = clients.may_connect(number(12), open);
    assert_eq!(answer, Err(Error::Gone));
}

/// A program that somebody has admitted needs no place until it asks something. The server hears of
/// its end anyway.
#[test]
fn a_server_hears_of_a_program_that_never_becomes_a_client() {
    let root = StandIn::root();
    let creator = Root::with_calls(root.client(20));
    let calls = Root::with_calls(root.client(SERVER));
    let mut clients = Clients::<u8, 1, _>::new(calls, root.notification()).unwrap();
    clients.find_or_add(number(20)).unwrap();
    // It is New, and has never run.
    let limit = memory::Limit::new(100).unwrap();
    let priority = Priority::new(5).unwrap();
    let new = creator.create(limit, priority, false).unwrap();
    assert_eq!(clients.expect(new), Ok(true));
    assert_eq!(clients.expect(new), Ok(true), "twice changes nothing");
    assert_eq!(clients.next_gone(), None);
    assert_eq!(clients.find(new), None, "it is no client");
    creator.stop(new).unwrap();
    assert_eq!(clients.next_gone(), Some(new));
    assert_eq!(clients.forget_one(new), None);
    assert_eq!(clients.next_gone(), None);
    // The one that has ended cannot be watched, and that is no error.
    assert_eq!(clients.expect(new), Ok(false));
}

/// "The server watches 256 programs already: `LimitReached`."
#[test]
fn a_server_cannot_expect_more_than_256_programs() {
    let root = StandIn::root();
    let calls = Root::with_calls(root.client(SERVER));
    let mut clients = Clients::<u8, 256, _>::new(calls, root.notification()).unwrap();
    for client in 100..200 {
        clients.find_or_add(number(client)).unwrap();
    }
    for program in 200..356 {
        assert_eq!(clients.expect(number(program)), Ok(true), "{program}");
    }
    let more = number(356);
    assert_eq!(clients.expect(more), Err(Error::LimitReached));
    assert_eq!(clients.find_or_add(more), Err(Error::LimitReached));
    // Those that it watches already can all become clients.
    for program in 200..356 {
        assert_eq!(clients.find_or_add(number(program)), Ok(&mut 0));
    }
    root.end(100);
    assert_eq!(clients.next_gone(), Some(number(100)));
    assert_eq!(clients.forget_one(number(100)), Some(0));
    assert_eq!(clients.expect(more), Ok(true));
}
