//! The log server, and the ports that it needs.

use orders::{LIMIT, Order, failure, name};
use protocol::log::{FIRST_PORT, PORT_COUNT, SERVICE};
use protocol::memory::Limit;
use protocol::programs::{Permission, PortRange, Priority};
use protocol::{Error, ProgramNumber};
use runtime::kernel;
use runtime::log::Log;
use runtime::root::Settings;

use crate::{HELPER, Init, passed};

impl Init {
    /// Starts the log server, and waits until it offers its service. Returns `None` if it has
    /// ended before.
    pub fn start_log(&self) -> Option<ProgramNumber> {
        let root = self.root;
        let settings = Settings {
            limit: Limit::new(LIMIT).unwrap(),
            // It should be above everybody who prints, but no program can be above `init`.
            priority: Priority::INIT,
            avx512: false,
            services: &[(name(SERVICE), Permission::Offer)],
        };
        let file = self.archive.file("log-server").unwrap();
        let loaded = root.load(file, &settings).unwrap();
        let ports = PortRange::new(FIRST_PORT, PORT_COUNT).unwrap();
        assert_eq!(root.give_ports(loaded.program, ports), Ok(()));
        assert_eq!(root.begin(loaded.program, loaded.start, 0), Ok(()));

        // `connect_later` would wait for ever if the server ended without offering anything.
        assert_eq!(root.watch(loaded.program), Ok(()));
        loop {
            match Log::new().connect() {
                Ok(server) => {
                    assert_eq!(server, loaded.program);
                    break;
                }
                Err(reason) => assert_eq!(reason, failure(Error::NotFound)),
            }
            if root.next_gone() != Ok(None) {
                return None;
            }
            // The server has the same priority, so this lets it go on.
            kernel::yield_now();
        }
        assert_eq!(root.unwatch(loaded.program), Ok(()));
        Some(loaded.program)
    }

    /// Two programs print at the same time, and one ends within a line.
    pub fn print_lines(&mut self) {
        // It prints half of a line, and waits at the post.
        let first = self.start(Order::PrintInParts);
        self.settle();
        self.run(Order::PrintLine);
        self.send(first, [0; 2]);
        self.expect(first, 0);
        self.run(Order::PrintUnfinished);
        passed!("programs print lines, and `xtask` checks that they do not mix");
    }

    /// Ends the log server, and starts it again. Returns the new one, or `None` if it does not
    /// start.
    pub fn restart_log(&mut self, log: ProgramNumber) -> Option<ProgramNumber> {
        let printer = self.start(Order::PrintAround);
        self.settle();
        self.stop(log);
        // This does nothing, and does not wait.
        runtime::println!("restart: lost");
        self.send(printer, [0; 2]);
        self.settle();
        let log = self.start_log()?;
        self.send(printer, [0; 2]);
        self.expect(printer, 0);
        passed!("without a log server, printing does nothing, and works again with the next one");
        Some(log)
    }

    /// Gives a port to a program.
    pub fn give_ports(&mut self) {
        let root = self.root;
        // The one that says how far the serial port is. Reading it changes nothing.
        let status = PortRange::new(FIRST_PORT + 5, 1).unwrap();
        let loaded = self.load(self.helper, LIMIT, HELPER, &[]).unwrap();
        let give = |program| root.give_ports(program, status);
        assert_eq!(give(loaded.program), Ok(()));
        let twice = give(loaded.program);
        assert_eq!(twice, Err(failure(Error::AlreadyExists)));
        let nobody = ProgramNumber::new(ProgramNumber::MAX).unwrap();
        assert_eq!(give(nobody), Err(failure(Error::NotFound)));

        let order = Order::UsePorts.encode();
        assert_eq!(root.begin(loaded.program, loaded.start, order), Ok(()));
        // It has not even run yet, because its priority is lower.
        let late = give(loaded.program);
        assert_eq!(late, Err(failure(Error::NotAllowed)));
        self.expect(loaded.program, 0);
        passed!("a program can use the ports that init has given it, and no others");
    }
}
