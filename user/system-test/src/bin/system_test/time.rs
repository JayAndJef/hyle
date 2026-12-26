//! Shares of the processor's time.

use orders::{LIMIT, Order, failure};
use protocol::memory::{Limit, PROGRAM_PAGES};
use protocol::programs::{Amount, INIT_TIME, Priority, TimeNote};
use protocol::{Error, ProgramNumber};

use crate::{Init, LOWEST, SERVER, passed};

/// How long a program with an amount of 100 runs at least before others come first. That is
/// half of what it gets for one period, so that the check does not depend on rounding.
const LEAST: u64 = 5_000_000;

impl Init {
    /// Gives shares to some programs. One of them computes without end, with a higher priority
    /// than others, and those run all the same.
    ///
    /// If its share does not limit it, `init` waits for ever.
    pub fn give_time(&self) {
        let root = self.root;
        let amount = |amount| Amount::new(amount).unwrap();
        let refused = |error| Err(failure(error));
        let create = || {
            let limit = Limit::new(PROGRAM_PAGES).unwrap();
            root.create(limit, Priority::new(LOWEST).unwrap(), false)
                .unwrap()
        };
        let time_of = |program| root.time_of(program).unwrap().unwrap();

        let busy = self.load(self.helper, LIMIT, SERVER, &[]).unwrap();
        let before = time_of(busy.program);
        assert_eq!(
            (before.owner, before.amount),
            (ProgramNumber::INIT, INIT_TIME)
        );
        assert!(before.nanoseconds > 0, "`init` has run");
        assert_eq!(root.give_share(busy.program, amount(100)), Ok(()));
        let new = TimeNote {
            owner: busy.program,
            amount: amount(100),
            nanoseconds: 0,
        };
        assert_eq!(time_of(busy.program), new);
        let twice = root.give_share(busy.program, amount(1));
        assert_eq!(twice, refused(Error::AlreadyExists));
        let other = create();
        let too_much = root.give_share(other, amount(821));
        assert_eq!(too_much, refused(Error::LimitReached));
        assert_eq!(root.give_share(other, amount(820)), Ok(()));
        passed!("init gives away its time, and not more than there is");

        let order = Order::Compute.encode();
        assert_eq!(root.begin(busy.program, busy.start, order), Ok(()));
        // Each time, this waits for a program with the lowest priority.
        for _ in 0..3 {
            self.run_lowest();
        }
        let used = time_of(busy.program).nanoseconds;
        assert!(used >= LEAST, "only {used} ns");
        assert_eq!(time_of(other).nanoseconds, 0);
        self.stop(busy.program);
        passed!("a program that computes without end leaves time for one with a lower priority");

        let gone = root.time_of(busy.program);
        assert_eq!(gone, Err(failure(Error::NotFound)));
        let next = create();
        assert_eq!(root.give_share(next, amount(100)), Ok(()));
        // The kernel's share has had another user before, and counts from 0 again.
        assert_eq!(time_of(next).nanoseconds, 0);
        self.stop(next);
        self.stop(other);
        passed!("the time of a program that has ended can be given to another one");
    }
}
