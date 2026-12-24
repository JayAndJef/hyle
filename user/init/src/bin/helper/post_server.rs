//! The server of the protocol [`post`]. It keeps requests, hears of ended clients, and
//! borrows a capability.

use abi::SlotName;
use orders::{BORROWED_CODE, TIMER, failure, name, post};
use protocol::{Error, ProgramNumber, memory, programs};
use runtime::calls::{SlotCalls, SystemCalls};
use runtime::client::Connection;
use runtime::clients::Clients;
use runtime::kernel;
use runtime::server::{Call, Context, Kept, Loop, Outcome, Server, Slots};

use crate::Helper;

/// How many Replies the server has. One of them always stays free.
const REPLIES: usize = 8;

/// See the [module](self).
struct Post {
    /// The clients, with the requests of those that wait.
    clients: Clients<Option<Kept>, 16>,
    /// How many clients have ended.
    ended: u64,
    /// The last one, or 0.
    last: u64,
    /// An empty slot for a capability that somebody lends.
    borrowed: SlotName,
    /// A slot for the interrupt of the timer.
    timer: SlotName,
    /// What has happened with the capability in `borrowed`.
    lent: post::Answer,
}

impl Post {
    /// Uses the capability of another program, and ends that program.
    fn borrow(&mut self) {
        let owner = Connection::new(self.borrowed);
        let usage = owner.ask(&memory::Request::Usage);
        let limit = match usage {
            Ok(memory::Answer::Usage { limit, .. }) => limit.get(),
            _ => 0,
        };
        let code = BORROWED_CODE;
        let exit = owner.ask(&programs::Request::Exit { code });
        // The root program has taken the capability back, with every copy.
        let is_empty = SystemCalls.is_empty(self.borrowed);
        let is_gone = exit == Err(failure(Error::Gone)) && is_empty;
        self.lent = post::Answer::Lent { limit, is_gone };
    }
}

impl Server for Post {
    type Request = post::Request;

    fn request(
        &mut self,
        request: post::Request,
        call: &mut Call<'_, post::Request>,
    ) -> Result<Outcome<post::Answer>, Error> {
        let answer = match request {
            post::Request::Fetch => {
                let place = self.clients.find_or_add(call.client())?;
                *place = Some(call.keep()?);
                return Ok(Outcome::Kept);
            }
            post::Request::Send { to, numbers } => {
                let client = ProgramNumber::new(to).and_then(|to| self.clients.find(to));
                let kept = client.and_then(Option::take).ok_or(Error::NotFound)?;
                call.answer(kept, Ok(post::Answer::Fetch(numbers)));
                post::Answer::Send
            }
            post::Request::News => post::Answer::News {
                waiting: self.clients.iter().filter(|kept| kept.is_some()).count() as u64,
                ended: self.ended,
                last: self.last,
            },
            post::Request::Lend(_) => {
                call.take_capability(self.borrowed)?;
                self.borrow();
                return Ok(Outcome::NoAnswer);
            }
            post::Request::Lent => self.lent,
            post::Request::LendTimer(_) => {
                call.take_capability(self.timer)?;
                post::Answer::LendTimer
            }
            post::Request::HasTimer => {
                // If it is there, this does no harm: nobody has connected the timer now.
                let served = kernel::acknowledge(self.timer, TIMER);
                post::Answer::HasTimer(served.is_ok())
            }
        };
        Ok(Outcome::Answer(answer))
    }

    fn signal(&mut self, _bits: u64, context: &mut Context<'_, post::Request>) {
        self.clients.forget_ended(|client, kept| {
            self.ended += 1;
            self.last = client.get();
            if let Some(kept) = kept {
                // Nobody waits any more, but this frees the Reply.
                context.answer(kept, Err(Error::Gone));
            }
        });
    }

    fn given_up(&mut self, client: ProgramNumber) {
        if let Some(kept) = self.clients.find(client) {
            *kept = None;
        }
    }
}

impl Helper {
    /// Asks whoever offers this service, and waits for the answer until that one ends.
    pub fn lose_server(&mut self, service: &str) {
        let server = self
            .root
            .connect_later(name(service), &mut self.slots)
            .unwrap();
        let answer = server.ask(&post::Request::Fetch);
        assert_eq!(answer, Err(failure(Error::Gone)));
    }

    /// Offers a service, and leaves all clients in the queue until somebody stops this program.
    pub fn offer_and_ignore(&mut self, service: &str) {
        let (root, slots) = (self.root, &mut self.slots);
        let notification = root.make_notification(slots).unwrap();
        let _endpoint = root.offer(name(service), slots).unwrap();
        let bits = kernel::wait(notification);
        panic!("nobody has this Notification, but a signal has come: {bits:?}");
    }

    /// Serves until somebody stops this program.
    pub fn serve_post(&mut self) {
        let (root, slots) = (self.root, &mut self.slots);
        let notification = root.make_notification(slots).unwrap();
        let replies = [(); REPLIES].map(|()| root.make_reply(slots).unwrap());
        let mut server = Post {
            clients: Clients::new(root, notification).unwrap(),
            ended: 0,
            last: 0,
            borrowed: slots.take().unwrap(),
            timer: slots.take().unwrap(),
            lent: post::Answer::Lent {
                limit: 0,
                is_gone: false,
            },
        };
        let target = slots.take();
        let endpoint = root.offer(name(post::SERVICE), slots).unwrap();
        let slots = Slots {
            endpoint,
            replies,
            notification: Some(notification),
            target,
        };
        let error = Loop::new(slots).run(&mut server, &mut SystemCalls);
        panic!("the post cannot receive any more: {error:?}");
    }
}
