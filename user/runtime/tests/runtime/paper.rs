//! A server on paper that writes down each request, and answers what a test has told it.
//!
//! Both are plain numbers, as the pages have them. So nothing of the crate `protocol` can hide a
//! mistake.
#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "a test fails by panicking"
)]

use std::collections::VecDeque;

use abi::SlotName;
use protocol::memory::Pages;
use protocol::{Error, Failure, Message, TypedAnswer, TypedRequest};
use runtime::clients::Clients;
use runtime::links::{Link, Links};
use runtime::root::Root;
use runtime::server::{Call, Outcome, Server};
use runtime::stand_in::root::RootStandIn;
use runtime::stand_in::{Client, Network, Node, StandIn};

use crate::common::name;

/// The size of the buffer in bytes. It is the smallest one that `files` gives.
pub const BUFFER_SIZE: usize = 4 * 4_096;

/// Any request.
#[derive(Clone, Copy, Debug)]
pub struct Plain(Message);

/// Any answer.
#[derive(Clone, Copy, Debug)]
pub struct PlainAnswer(Message);

impl TypedRequest for Plain {
    type Answer = PlainAnswer;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(message: &Message) -> Result<Self, Error> {
        Ok(Self(*message))
    }
}

impl TypedAnswer for PlainAnswer {
    type Request = Plain;

    fn encode(&self) -> Message {
        self.0
    }

    fn decode(_: &Plain, message: &Message) -> Result<Self, Failure> {
        Ok(Self(*message))
    }
}

/// A request that has arrived, apart from those for a buffer.
#[derive(Clone, Debug)]
pub struct Arrived {
    pub label: u64,
    pub words: [u64; 4],
    pub has_capability: bool,
    /// What was in the buffer, or nothing without one.
    pub buffer: Vec<u8>,
}

/// The server.
pub struct Paper<'a> {
    clients: Clients<(), 4, Client<'a, RootStandIn>>,
    requests: Vec<Arrived>,
    /// What comes next, with what is in the buffer then.
    answers: VecDeque<(Message, Vec<u8>)>,
}

impl Server for Paper<'_> {
    type Request = Plain;

    fn request(
        &mut self,
        Plain(message): Plain,
        call: &mut Call<'_, Plain>,
    ) -> Result<Outcome<PlainAnswer>, Error> {
        let client = call.client();
        // `buffer` is operation 1 of every protocol.
        if message.label & 0xffff == 1 {
            let buffer = self.clients.open_buffer(client, Pages::new(4).unwrap())?;
            let words = [buffer.number, buffer.pages, 0, 0];
            return Ok(Outcome::Answer(PlainAnswer(Message::success(words))));
        }
        let buffer = self.clients.buffer(client).ok();
        let mut bytes = vec![0; buffer.map_or(0, |buffer| buffer.size())];
        if let Some(buffer) = buffer {
            buffer.read(0, &mut bytes).unwrap();
        }
        self.requests.push(Arrived {
            label: message.label,
            words: message.words,
            has_capability: message.capability.is_some(),
            buffer: bytes,
        });
        let next = self.answers.pop_front();
        let (answer, bytes) = next.expect("nobody has said what to answer");
        if !bytes.is_empty() {
            let buffer = self.clients.buffer(client)?;
            buffer.write(0, &bytes).unwrap();
        }
        Ok(Outcome::Answer(PlainAnswer(answer)))
    }
}

/// The link of a test to the server, and what a test wants to know of it.
pub struct Desk<'w, 'a> {
    pub server: &'w StandIn<Paper<'a>>,
    pub link: &'w Link<Node<'w, 'w>>,
}

impl Desk<'_, '_> {
    /// Says what the server answers next, after all that it was told before.
    pub fn answer(&self, words: [u64; 4]) {
        self.answer_with(words, b"");
    }

    /// The same, with these bytes at the start of the buffer.
    pub fn answer_with(&self, words: [u64; 4], bytes: &[u8]) {
        let next = (Message::success(words), bytes.to_vec());
        self.server.server().answers.push_back(next);
    }

    /// Lets the next request fail.
    pub fn refuse(&self, error: Error) {
        let next = (error.encode(), Vec::new());
        self.server.server().answers.push_back(next);
    }

    /// Returns the requests since the last call. All answers must have been used.
    pub fn take(&self) -> Vec<Arrived> {
        let mut server = self.server.server();
        assert!(server.answers.is_empty(), "a request is missing");
        std::mem::take(&mut server.requests)
    }

    /// Checks that there was exactly one request since the last call, and that these bytes were
    /// at the start of the buffer.
    pub fn has_sent(&self, label: u64, words: [u64; 4], bytes: &[u8]) {
        let requests = self.take();
        let [request] = &requests[..] else {
            panic!("not one request: {requests:?}");
        };
        assert_eq!((request.label, request.words), (label, words));
        assert!(!request.has_capability);
        assert!(request.buffer.starts_with(bytes), "{label:x}");
    }

    /// Makes a Notification that the program has.
    pub fn notification(&self) -> SlotName {
        self.server.notification()
    }
}

/// Runs a test with a program that has a link to the server.
pub fn with_paper(test: impl FnOnce(&Desk<'_, '_>)) {
    let root = StandIn::root();
    let calls = Root::with_calls(root.client(7));
    let server = StandIn::new(Paper {
        clients: Clients::new(calls, root.notification()).unwrap(),
        requests: Vec::new(),
        answers: VecDeque::new(),
    });
    let network = Network::new(&root);
    network.add(7, name("paper"), &server).unwrap();
    let links = Links::new(network.root(12));
    let link = links.get(name("paper")).unwrap();
    test(&Desk {
        server: &server,
        link,
    });
}
