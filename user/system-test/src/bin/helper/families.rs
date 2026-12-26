//! Programs that start others: what they can give away, and how all of them end together.

use alloc::vec;
use alloc::vec::Vec;

use orders::{FAMILY, LIMIT, Order, failure, name, post};
use protocol::memory::{Access, Limit, PAGE_SIZE, PROGRAM_PAGES, SharedAccess};
use protocol::programs::{Ending, Permission, Priority, StartAddress};
use protocol::{Error, ProgramNumber, log};
use runtime::kernel;
use runtime::root::Settings;

use crate::Helper;

/// The limit of a program that [follows](Order::Follow), in Pages. At one moment, three
/// programs with [`LIMIT`] count for it, and it has two copies of the file.
const FOLLOWER: u64 = 2500;

/// An address where no program here has anything. One that begins there crashes at once.
const NOWHERE: u64 = 0x6000_0000;

/// How often a program looks whether another one is gone.
const LOOKS: u32 = 10_000;

impl Helper {
    /// Gives a child all that it has left of its limit, and gets it back in two parts.
    pub fn give_away(&mut self) {
        let root = self.root;
        let refused = failure(Error::LimitReached);
        let usage = || root.usage().unwrap();
        let lowest = Priority::new(0).unwrap();
        let create = |pages| root.create(Limit::new(pages).unwrap(), lowest, false);

        let before = usage();
        assert_eq!(before.given, 0);
        let left = before.limit.get() - before.used;
        assert_eq!(create(left + 1), Err(refused));
        let child = create(left).unwrap();
        assert_eq!((usage().used, usage().given), (before.limit.get(), left));
        // Nothing is left, neither for the program itself nor for another child.
        let page = root.map(1, Access::ReadWrite);
        assert_eq!(page.unwrap_err(), refused);
        assert_eq!(create(PROGRAM_PAGES), Err(refused));

        // The child has a lower priority, so it does nothing before this program waits.
        let start = StartAddress::new(NOWHERE).unwrap();
        root.begin(child, start, 0).unwrap();
        let notification = root.make_notification(&mut self.slots).unwrap();
        root.listen(notification).unwrap();
        root.watch(child).unwrap();
        assert_eq!(usage().given, left);
        loop {
            kernel::wait(notification).unwrap();
            if let Some(gone) = root.next_gone().unwrap() {
                assert_eq!(gone, child);
                break;
            }
        }
        // The signal comes shortly before all of it is gone. Until then, nothing changes, and
        // afterwards the result counts.
        let mut looks = 0..LOOKS;
        let is_gone = looks.any(|_| {
            let given = usage().given;
            assert!(given == left || given == PROGRAM_PAGES, "{given}");
            kernel::yield_now();
            given == PROGRAM_PAGES
        });
        assert!(is_gone, "the child never ends");
        assert_eq!(create(left), Err(refused));
        let Ok(Ending::Crashed(crash)) = root.wait(child) else {
            panic!("the child should have crashed");
        };
        assert_eq!(crash.address(), Some(NOWHERE));
        assert_eq!(usage(), before);

        // All of it can be given away again.
        let child = create(left).unwrap();
        root.stop(child).unwrap();
        assert_eq!(root.wait(child), Ok(Ending::Stopped));
        assert_eq!(usage(), before);
    }

    /// Creates a program, and lets `init` look at it.
    pub fn have_child(&mut self) {
        self.exchange(5);
        let limit = Limit::new(PROGRAM_PAGES).unwrap();
        let child = self.root.create(limit, Priority::new(0).unwrap(), false);
        let child = child.unwrap();
        // Only `init` may ask, and not even its creator.
        let refused = Err(failure(Error::NotAllowed));
        assert_eq!(self.root.is_untrusted(child), refused);
        self.fetch();
    }

    /// Is the first program of a family of three generations. Returns the numbers of its
    /// children, as [`Order::Lead`] says.
    pub fn lead(&mut self, priority: u64) -> u64 {
        let root = self.root;
        let file = self.receive_file();
        let heir = Order::Follow(priority - 1);
        let children = self.start_family(&file, priority, heir, FOLLOWER);

        // The next generation starts programs from the same file.
        let pages = (file.len() as u64).div_ceil(PAGE_SIZE);
        let copy = root.map(pages, Access::ReadWrite).unwrap();
        copy.write(0, &file).unwrap();
        let [_, heir, _] = children;
        let share = root.share(&copy, SharedAccess::Read, heir).unwrap();
        let post = root.connect(name(post::SERVICE), &mut self.slots).unwrap();
        let sent = post.ask(&post::Request::Send {
            to: heir.get(),
            numbers: [share, file.len() as u64],
        });
        assert_eq!(sent, Ok(post::Answer::Send));

        // `init` sends this when everybody waits for something.
        self.fetch();
        orders::join(children.map(ProgramNumber::get))
    }

    /// Is the second program of the family. It ends only with the first one.
    pub fn follow(&mut self, priority: u64) {
        let file = self.receive_file();
        self.start_family(&file, priority, Order::OfferFamily, LIMIT);
        let numbers = self.fetch();
        panic!("the family should have ended, and not got {numbers:?}");
    }

    /// Copies the file that another program shares. A borrowed Page cannot be copied into a
    /// new program.
    fn receive_file(&mut self) -> Vec<u8> {
        let [share, length] = self.fetch();
        let shared = self.root.map_shared(share, None).unwrap();
        let mut file = vec![0; length as usize];
        shared.read(0, &mut file).unwrap();
        self.root.unmap(shared).unwrap();
        file
    }

    /// Starts three programs, and returns their numbers: one that has ended, but whose result
    /// nobody has asked for, one with the order `heir`, which waits for something by now, and
    /// one that has not begun. `priority` is that of this program.
    fn start_family(
        &self,
        file: &[u8],
        priority: u64,
        heir: Order,
        limit: u64,
    ) -> [ProgramNumber; 3] {
        let root = self.root;
        let services = [
            (name(log::SERVICE), Permission::Connect),
            (name(post::SERVICE), Permission::Connect),
            (name(FAMILY), Permission::Offer),
        ];
        let start = |priority, limit, order: Order| {
            let settings = Settings {
                limit: Limit::new(limit).unwrap(),
                priority: Priority::new(priority).unwrap(),
                avx512: false,
                services: &services,
            };
            root.start(file, &settings, order.encode()).unwrap()
        };
        let ended = start(priority - 1, LIMIT, Order::Exit(77));
        let heir = start(priority - 1, limit, heir);
        // Its priority is lower than that of the other two. So when it has ended, the first
        // one has ended too, and the second one waits for something.
        let last = start(priority - 2, LIMIT, Order::Exit(0));
        assert_eq!(root.wait(last), Ok(Ending::Exited { code: 0 }));
        let lowest = Priority::new(0).unwrap();
        let limit = Limit::new(LIMIT).unwrap();
        let new = root.create(limit, lowest, false).unwrap();
        [ended, heir, new]
    }
}
