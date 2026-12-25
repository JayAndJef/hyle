//! What a program may do, and what not.

use alloc::format;

use orders::{PRINT, PROGRAMS, failure, name, post};
use protocol::memory::Limit;
use protocol::programs::{Ending, Interrupt, Permission, PortRange, Priority};
use protocol::{Error, ProgramNumber, log};
use runtime::calls::{SlotCalls, SystemCalls};
use runtime::log::Log;

use crate::Helper;

impl Helper {
    /// Connects to the post, and waits until two numbers come.
    pub fn fetch(&mut self) -> [u64; 2] {
        let post = self
            .root
            .connect_later(name(post::SERVICE), &mut self.slots);
        let answer = post.unwrap().ask(&post::Request::Fetch);
        let Ok(post::Answer::Fetch(numbers)) = answer else {
            panic!("{answer:?}");
        };
        numbers
    }

    /// May connect to `example` and to `programs` and offer `print`, and tries everything else.
    /// `own` is its number.
    pub fn try_services(&mut self, own: u64) {
        let (root, slots) = (self.root, &mut self.slots);
        let not_allowed = failure(Error::NotAllowed);
        let not_found = failure(Error::NotFound);
        let example = name(example::SERVICE);

        let first = root.connect(example, slots).unwrap();
        let second = root.connect(example, slots).unwrap();
        assert_eq!(first.server(), second.server());
        // The older capability has disappeared, and the new one works.
        assert!(SystemCalls.is_empty(first.slot()));
        let describe = protocol::example::Request::Describe;
        assert_eq!(first.ask(&describe), Err(failure(Error::Gone)));
        assert!(second.ask(&describe).is_ok());
        // Nobody can receive the messages for a server.
        let received = runtime::kernel::recv(second.slot(), 0, 0);
        assert_eq!(received, Err(abi::Error::MissingRight));

        // There is a post, but nobody offers `secret`. The answers are the same.
        for other in [post::SERVICE, "secret", "1/secret", log::SERVICE] {
            let other = name(other);
            assert_eq!(root.connect(other, slots).unwrap_err(), not_allowed);
            assert_eq!(root.connect_later(other, slots).unwrap_err(), not_allowed);
            assert_eq!(root.offer(other, slots), Err(not_allowed));
        }
        assert_eq!(root.offer(example, slots), Err(not_allowed));
        assert_eq!(root.offer(name(PROGRAMS), slots), Err(not_allowed));
        let printed = Log::new().print("ERROR it may not print\n");
        assert_eq!(printed, Err(not_allowed));
        // This permission it has, but there is no such service.
        let programs = root.connect(name(PROGRAMS), slots);
        assert_eq!(programs.unwrap_err(), not_found);
        // No name has a special meaning.
        assert!(root.offer(name(PRINT), slots).is_ok());

        // Names that start with its own number are free for it.
        let shell = name(&format!("{own}/shell"));
        let endpoint = root.offer(shell, slots).unwrap();
        let nothing = runtime::kernel::Message::default();
        let sent = runtime::kernel::send(endpoint, nothing);
        assert_eq!(sent, Err(abi::Error::MissingRight));

        // It can pass on what it has, and nothing else.
        let usage = root.usage().unwrap();
        let limit = Limit::new(80).unwrap();
        let low = Priority::new(1).unwrap();
        let too_large = Limit::new(usage.limit.get() + 1).unwrap();
        let refused = root.create(too_large, low, false);
        assert_eq!(refused, Err(failure(Error::LimitReached)));
        let above = Priority::new(Priority::MAX).unwrap();
        assert_eq!(root.create(limit, above, false), Err(not_allowed));
        // The priority counts first.
        assert_eq!(root.create(too_large, above, false), Err(not_allowed));
        let child = root.create(limit, low, false).unwrap();
        for (other, permission) in [
            ("secret", Permission::Connect),
            (post::SERVICE, Permission::Connect),
            (log::SERVICE, Permission::Connect),
            (example::SERVICE, Permission::Offer),
            (example::SERVICE, Permission::ConnectAndOffer),
            (PROGRAMS, Permission::Offer),
        ] {
            let result = root.allow(child, permission, name(other));
            assert_eq!(result, Err(not_allowed), "{other}");
        }
        assert_eq!(root.allow(child, Permission::Connect, example), Ok(()));
        assert_eq!(root.allow(child, Permission::Connect, shell), Ok(()));
        // Whoever may offer a service may also let others connect to it.
        let print = name(PRINT);
        assert_eq!(root.allow(child, Permission::Connect, print), Ok(()));
        // Only `init` gives ports, and only to programs that it has created.
        let ports = PortRange::new(log::FIRST_PORT, log::PORT_COUNT).unwrap();
        assert_eq!(root.give_ports(child, ports), Err(not_allowed));
        assert_eq!(root.give_ports(ProgramNumber::INIT, ports), Err(not_found));
        // The same holds for interrupts.
        let keyboard = Interrupt::new(1).unwrap();
        let given = root.give_interrupt(child, keyboard);
        assert_eq!(given, Err(not_allowed));
        let given = root.give_interrupt(ProgramNumber::INIT, keyboard);
        assert_eq!(given, Err(not_found));
        root.stop(child).unwrap();
        assert_eq!(root.wait(child), Ok(Ending::Stopped));
    }

    /// Lends its capability for the root program to the post, which ends this program with it.
    pub fn lend(&mut self) {
        let post = self.root.connect(name(post::SERVICE), &mut self.slots);
        let request = post::Request::Lend(protocol::programs::ROOT_SLOT);
        let answer = post.unwrap().ask(&request);
        panic!("the program should have ended, and not got {answer:?}");
    }
}
