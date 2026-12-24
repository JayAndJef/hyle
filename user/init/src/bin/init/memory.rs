//! Memory: how much there is, and who sees it.

use orders::{Order, count_pages, failure};
use protocol::Error;
use protocol::memory::{Access, SharedAccess};

use crate::{HELPER, Init, passed};

/// The limit of the program that reaches it. It has to be more than its file, its heap and
/// its list need together.
const SMALL_LIMIT: u64 = 1000;

/// The size of a Page in bytes.
const PAGE: u64 = 4096;

impl Init {
    /// Returns how many Pages `init` can map now.
    pub fn free_ram(&self) -> u64 {
        let all = orders::take_all_ram(&self.root);
        let count = count_pages(&all);
        for range in all {
            assert_eq!(self.root.unmap(range), Ok(()));
        }
        count
    }

    /// A program uses more than it had at first, up to its limit.
    pub fn reach_limit(&self) {
        let order = Order::ReachLimit(SMALL_LIMIT);
        self.expect(self.start_with(order, SMALL_LIMIT, HELPER), 0);
        passed!("a program gets memory until its limit, and then LimitReached");
    }

    /// A program uses all RAM that is free.
    pub fn use_ram(&self) {
        // All that `init` can give away. This is still more than the RAM that is free, because
        // the root program keeps a part of it for itself.
        let usage = self.root.usage().unwrap();
        let limit = usage.limit.get() - usage.used;
        let mut last = 0;
        // The second one gets the RAM that the first one has written to, and checks that it is
        // empty.
        for _ in 0..2 {
            let program = self.start_with(Order::TakeAllRam, limit, HELPER);
            let ending = self.root.wait(program);
            let Ok(protocol::programs::Ending::Exited { code }) = ending else {
                panic!("{ending:?}");
            };
            // 101 is the code of a program that has panicked.
            assert!(
                code > 1000 && code >= last,
                "only {code} Pages, before {last}"
            );
            last = code;
        }
        // It sees the same as `init`, apart from the Pages of the program itself.
        assert!(self.free_ram() > last);
        passed!("OutOfMemory after {last} Pages, all of them empty at first and usable");
    }

    /// Shares memory with other programs.
    pub fn share(&mut self) {
        let not_allowed = Err(failure(Error::NotAllowed));
        let page = self.root.map(1, Access::ReadWrite).unwrap();
        // Where it starts in a Page does not matter to the two programs, but 0 is empty.
        page.write(0, &41_u64.to_le_bytes()).unwrap();
        let writer = self.start(Order::CountUp);
        let first = self.root.share(&page, SharedAccess::ReadWrite, writer);
        let again = self.root.share(&page, SharedAccess::ReadWrite, writer);
        assert_ne!(first.unwrap(), again.unwrap());
        self.send(writer, [first.unwrap(), 0]);
        self.expect(writer, 0);
        let mut number = [0; 8];
        page.read(0, &mut number).unwrap();
        assert_eq!(u64::from_le_bytes(number), 42);

        let constant = self.root.map(1, Access::Read).unwrap();
        let reader = self.start(Order::WriteToReadOnly);
        let refused = self.root.share(&constant, SharedAccess::ReadWrite, reader);
        assert_eq!(refused, not_allowed);
        let share = self.root.share(&page, SharedAccess::Read, reader).unwrap();
        self.send(reader, [share, 0]);
        self.expect_forbidden(reader, orders::SHARED_AT..orders::SHARED_AT + 1);
        page.read(0, &mut number).unwrap();
        assert_eq!(u64::from_le_bytes(number), 42);
        assert_eq!(page.size() as u64, PAGE);
        for range in [page, constant] {
            assert_eq!(self.root.unmap(range), Ok(()));
        }
        passed!("shared memory works in both directions, and only as its owner allows");
    }
}
