//! What a program may do, and what not.

use alloc::format;
use alloc::vec;

use orders::{CHILD_CODE, CHILD_LIMIT, Order, failure, name, post};
use protocol::Error;
use protocol::memory::Limit;
use protocol::programs::{Ending, PRINT_NAME, PROGRAMS_NAME, Permission, Priority};
use runtime::calls::{SlotCalls, SystemCalls};
use runtime::root::Settings;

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

    /// May connect to `example` and to `programs`, and tries everything else. `own` is its
    /// number.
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
        for other in [post::SERVICE, "secret", "1/secret", PRINT_NAME] {
            let other = name(other);
            assert_eq!(root.connect(other, slots).unwrap_err(), not_allowed);
            assert_eq!(root.connect_later(other, slots).unwrap_err(), not_allowed);
            assert_eq!(root.offer(other, slots), Err(not_allowed));
        }
        assert_eq!(root.offer(example, slots), Err(not_allowed));
        assert_eq!(root.offer(name(PROGRAMS_NAME), slots), Err(not_allowed));
        assert_eq!(root.print("ERROR it may not print\n"), Err(not_allowed));
        // This permission it has, but there is no such service.
        let programs = root.connect(name(PROGRAMS_NAME), slots);
        assert_eq!(programs.unwrap_err(), not_found);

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
        let above = Limit::new(usage.limit.get() + 1).unwrap();
        assert_eq!(root.create(above, low, false), Err(not_allowed));
        let above = Priority::new(Priority::MAX).unwrap();
        assert_eq!(root.create(limit, above, false), Err(not_allowed));
        let child = root.create(limit, low, false).unwrap();
        for (other, permission) in [
            ("secret", Permission::Connect),
            (post::SERVICE, Permission::Connect),
            (PRINT_NAME, Permission::Connect),
            (example::SERVICE, Permission::Offer),
            (example::SERVICE, Permission::ConnectAndOffer),
            (PROGRAMS_NAME, Permission::Offer),
        ] {
            let result = root.allow(child, permission, name(other));
            assert_eq!(result, Err(not_allowed), "{other}");
        }
        assert_eq!(root.allow(child, Permission::Connect, example), Ok(()));
        assert_eq!(root.allow(child, Permission::Connect, shell), Ok(()));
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

    /// Starts programs from memory that `init` shares, and ends before they do. Returns their
    /// numbers in one, as [`Order::Leave`] says.
    pub fn leave(&mut self, priority: u64) -> u64 {
        let [share, length] = self.fetch();
        let root = self.root;
        // A borrowed Page cannot be copied into a program, so the file is copied first.
        let shared = root.map_shared(share, None).unwrap();
        let mut file = vec![0; length as usize];
        shared.read(0, &mut file).unwrap();
        let start = |priority, code| {
            let settings = Settings {
                limit: Limit::new(CHILD_LIMIT).unwrap(),
                priority: Priority::new(priority).unwrap(),
                avx512: false,
                services: &[],
            };
            root.start(&file, &settings, Order::Exit(code).encode())
                .unwrap()
        };
        // When the second one has ended, the first one has ended too, because its priority is
        // higher. Nobody has asked for its result.
        let ended = start(priority, CHILD_CODE);
        let second = start(priority - 1, 0);
        assert_eq!(root.wait(second), Ok(Ending::Exited { code: 0 }));
        // This one gets no time before this program has ended, because its priority is lower.
        let running = start(priority, CHILD_CODE + 1);
        let limit = Limit::new(CHILD_LIMIT).unwrap();
        let new = root
            .create(limit, Priority::new(priority).unwrap(), false)
            .unwrap();
        orders::join([ended.get(), running.get(), new.get()])
    }
}
