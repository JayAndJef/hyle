//! Programs that find and use each other.

use example::capitals;
use orders::{Order, failure, name, post};
use protocol::memory::{CHOICE_START, SharedAccess};
use protocol::programs::{PRINT_NAME, PROGRAMS_NAME, Permission};
use protocol::{Argument, Error, ProgramNumber};
use runtime::kernel;

use crate::{HELPER, Init, LIMIT, passed};

impl Init {
    /// Starts clients before their server.
    pub fn wait_for_late_server(&mut self) {
        let clients = [1, 2].map(|number| self.start(Order::Exchange(number)));
        self.settle();
        // They are waiting now, because there is no such service.
        let missing = self.root.connect(name(example::SERVICE), &mut self.slots);
        assert_eq!(missing.unwrap_err(), failure(Error::NotFound));
        let server = self.start_example();
        for client in clients {
            self.expect(client, 0);
        }
        // The service ends with its server.
        self.stop(server);
        let missing = self.root.connect(name(example::SERVICE), &mut self.slots);
        assert_eq!(missing.unwrap_err(), failure(Error::NotFound));
        passed!("clients that start before their server get an answer when it is there");
    }

    /// Two clients use the example server at the same time, and then the client from the
    /// archive does.
    pub fn exchange(&self) {
        let clients = [3, 4].map(|number| self.start(Order::Exchange(number)));
        for client in clients {
            self.expect(client, 0);
        }
        passed!("a server and two clients exchange 64 KiB through buffers");

        let file = self.archive.file("example-client").unwrap();
        let services = [(name(example::SERVICE), Permission::Connect)];
        let clients = [20, 21].map(|number| {
            let loaded = self.load(file, LIMIT, HELPER, &services).unwrap();
            let begun = self.root.begin(loaded.program, loaded.start, number);
            assert_eq!(begun, Ok(()));
            loaded.program
        });
        for client in clients {
            self.expect(client, 0);
        }
        passed!("example-client and example-server work as programs");
    }

    /// What a program may not do, and what not even `init` may do.
    pub fn try_services(&mut self) {
        let not_allowed = failure(Error::NotAllowed);
        let not_found = failure(Error::NotFound);
        for permission in [PROGRAMS_NAME, PRINT_NAME] {
            let offered = self.root.offer(name(permission), &mut self.slots);
            assert_eq!(offered, Err(not_allowed));
            let connected = self.root.connect(name(permission), &mut self.slots);
            assert_eq!(connected.unwrap_err(), not_found);
            let connected = self.root.connect_later(name(permission), &mut self.slots);
            assert_eq!(connected.unwrap_err(), not_found);
        }

        let services = [example::SERVICE, PROGRAMS_NAME];
        let services = services.map(|service| (name(service), Permission::Connect));
        // Without the permission to print, so that it can be tested too. If a check in this
        // helper fails, only its code 101 tells.
        let settings = runtime::root::Settings {
            limit: protocol::memory::Limit::new(LIMIT).unwrap(),
            priority: protocol::programs::Priority::new(HELPER).unwrap(),
            avx512: false,
            services: &services,
        };
        let loaded = self.root.load(self.helper, &settings).unwrap();
        // A program does not know its own number, so it is told.
        let order = Order::TryServices(loaded.program.get()).encode();
        self.root
            .begin(loaded.program, loaded.start, order)
            .unwrap();
        self.expect(loaded.program, 0);
        passed!("NotAllowed for every service, limit and priority that is not allowed");
    }

    /// Stops a client while the server keeps its request.
    pub fn stop_waiting_client(&mut self) {
        // Those from the tests before.
        self.settle();
        let news = |init: &mut Self| match init.ask_post(&post::Request::News) {
            post::Answer::News {
                waiting,
                ended,
                last,
            } => (waiting, ended, last),
            other => panic!("{other:?}"),
        };
        let (waiting, ended, _) = news(self);
        assert_eq!(waiting, 0);
        let [first, second] = [(); 2].map(|()| self.start(Order::Fetch));
        self.settle();
        assert_eq!(news(self).0, 2);
        self.stop(first);
        self.settle();
        assert_eq!(news(self), (1, ended + 1, first.get()));
        // The other one still gets its answer.
        self.send(second, [6, 0]);
        self.expect(second, 6);
        self.settle();
        assert_eq!(news(self), (0, ended + 2, second.get()));
        passed!("a server hears of a client that is stopped in a call, and goes on");
    }

    /// Asks about programs that are strangers to each other.
    pub fn ask_about_strangers(&mut self) {
        // The example server and `init` share a buffer, which nobody else can map.
        let example = self.connect(example::SERVICE);
        let buffer = example.open_buffer(&self.root, capitals::NUMBER).unwrap();
        let server = example.server().unwrap();
        self.run(Order::AskAboutStranger(server.get()));

        // `init` is a client of this server, and has created it. So it may ask.
        assert_eq!(self.root.watch(server), Ok(()));
        let nobody = ProgramNumber::new(ProgramNumber::MAX).unwrap();
        let not_found = Err(failure(Error::NotFound));
        assert_eq!(self.root.watch(nobody), not_found);
        // Nobody passes on what somebody else shares.
        let shared = self.root.share(&buffer, SharedAccess::Read, server);
        assert_eq!(shared, Err(failure(Error::NotFound)));
        self.root.unmap(buffer).unwrap();
        self.hang_up(&example);
        passed!("programs learn nothing about others that they do not know");
    }

    /// Listens with something wrong, with another Notification, and with one that it takes
    /// back.
    pub fn change_notification(&mut self) {
        let root = self.root;
        let [first, second] = [(); 2].map(|()| root.make_notification(&mut self.slots).unwrap());
        // Returns a program that waits, after `init` has asked to be told about its end.
        let watched = |init: &Self| {
            let program = init.start(Order::Fetch);
            init.settle();
            assert_eq!(root.watch(program), Ok(()));
            program
        };
        // Each time, there is a signal at the start.
        assert_eq!(root.listen(first), Ok(()));
        assert_eq!(kernel::wait(first), Ok(1));

        // An Endpoint cannot be signalled. The first Notification stays.
        let post = self.connect(post::SERVICE);
        let wrong = failure(Error::InvalidArgument(Argument::Capability));
        assert_eq!(root.listen(post.slot()), Err(wrong));
        self.hang_up(&post);
        let program = watched(self);
        self.stop(program);
        assert_eq!(kernel::wait(first), Ok(1));
        assert_eq!(root.next_gone(), Ok(Some(program)));

        // The second one replaces the first.
        assert_eq!(root.listen(second), Ok(()));
        assert_eq!(kernel::wait(second), Ok(1));
        let program = watched(self);
        self.stop(program);
        assert_eq!(kernel::wait(second), Ok(1));
        assert_eq!(root.next_gone(), Ok(Some(program)));

        // Without a Notification, there is no signal, but the end is still noted.
        let program = watched(self);
        assert_eq!(kernel::revoke(second), Ok(()));
        self.stop(program);
        assert_eq!(root.next_gone(), Ok(Some(program)));
        assert_eq!(root.next_gone(), Ok(None));
        assert_eq!(root.listen(second), Ok(()));
        assert_eq!(kernel::wait(second), Ok(1));
        passed!("a program can change and take back the Notification with which it listens");
    }

    /// Ends the post while one client waits for its answer, and then a server that has not
    /// even received the request.
    pub fn end_server_in_call(&mut self, post: ProgramNumber) {
        let client = self.start(Order::LosePost);
        self.settle();
        let news = self.ask_post(&post::Request::News);
        assert!(matches!(news, post::Answer::News { waiting: 1, .. }));
        self.stop(post);
        self.expect(client, 0);

        let order = Order::IgnorePost.encode();
        let server = self.start_server(self.helper, order, post::SERVICE);
        let client = self.start(Order::LosePost);
        self.settle();
        self.stop(server);
        self.expect(client, 0);
        passed!("whoever waits for a server gets Gone when it ends, with or without a Reply");
    }

    /// Ends the example server while two clients have a buffer of it. Returns the next one.
    pub fn end_server(&mut self, server: ProgramNumber) -> ProgramNumber {
        let notification = self.root.make_notification(&mut self.slots).unwrap();
        assert_eq!(self.root.listen(notification), Ok(()));
        // The signal at the start.
        assert_eq!(kernel::wait(notification), Ok(1));
        assert_eq!(self.root.next_gone(), Ok(None));
        assert_eq!(self.root.watch(server), Ok(()));
        let writer = self.start(Order::Survive);
        let reader = self.start(Order::ReadAfterEnd);
        self.settle();

        self.stop(server);
        assert_eq!(kernel::wait(notification), Ok(1));
        assert_eq!(self.root.next_gone(), Ok(Some(server)));
        assert_eq!(self.root.next_gone(), Ok(None));
        self.send(reader, [0; 2]);
        self.expect_forbidden(reader, CHOICE_START..CHOICE_START + 1);
        self.send(writer, [0; 2]);
        self.settle();
        // The writer has found out that its server is gone, and waits for the next one.
        let server = self.start_example();
        self.expect(writer, 0);
        passed!("after the end of a server, a client can write to its buffer and go on");
        server
    }
}
