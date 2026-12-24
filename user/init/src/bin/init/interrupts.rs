//! Interrupts for drivers.

use orders::{INTERRUPTS, LIMIT, Order, TIMER, TIMER_PORT, TIMER_PORTS, failure, name, post};
use protocol::Error;
use protocol::programs::{Interrupt, Permission, PortRange};

use crate::{HELPER, Init, passed};

impl Init {
    /// Starts two drivers for the old PC timer, one after the other, and a program without
    /// interrupts.
    pub fn give_interrupts(&mut self) {
        let root = self.root;
        let ports = PortRange::new(TIMER_PORT, TIMER_PORTS).unwrap();
        // One that nobody has got.
        let other = 5;
        let services = [(name(post::SERVICE), Permission::Connect)];
        // The first one leaves a timer that runs, and a tick that it has not served.
        for _ in 0..2 {
            let loaded = self.load(self.helper, LIMIT, HELPER, &services).unwrap();
            assert_eq!(root.give_ports(loaded.program, ports), Ok(()));
            let give = |number| {
                let interrupt = Interrupt::new(number).unwrap();
                root.give_interrupt(loaded.program, interrupt)
            };
            for number in INTERRUPTS {
                assert_eq!(give(number), Ok(()));
            }
            assert_eq!(give(TIMER), Err(failure(Error::AlreadyExists)));
            assert_eq!(give(other), Err(failure(Error::LimitReached)));
            let order = Order::HearTimer.encode();
            assert_eq!(root.begin(loaded.program, loaded.start, order), Ok(()));
            // It has not even run yet, because its priority is lower.
            assert_eq!(give(other), Err(failure(Error::NotAllowed)));
            self.expect(loaded.program, 0);
            // The driver had lent it to the post.
            let has_it = self.ask_post(&post::Request::HasTimer);
            assert_eq!(has_it, post::Answer::HasTimer(false));
        }
        passed!("two drivers, one after the other, hear the interrupts that init has given them");
        passed!("an interrupt disappears with its driver, also where the driver has lent it");
        self.run(Order::BindNothing);
        passed!("a program without interrupts cannot connect one");
    }
}
