//! What a program finds at its start, and how it uses memory.

use alloc::vec::Vec;
use core::hint::black_box;
use core::sync::atomic::{AtomicU64, Ordering};

use abi::SlotName;
use orders::{SHARED_AT, count_pages, failure};
use protocol::memory::{Access, Address, STACK_END, STACK_START};
use protocol::programs::{LAST_SLOT, ROOT_SLOT};
use protocol::{Error, ProgramNumber};
use runtime::calls::{SlotCalls, SystemCalls};
use runtime::kernel;

use crate::Helper;

/// A variable that starts with a value.
static WITH_VALUE: AtomicU64 = AtomicU64::new(42);

/// Three Pages of variables that start with 0. The file does not hold them.
static EMPTY: [AtomicU64; 1536] = [const { AtomicU64::new(0) }; 1536];

/// The size of a Page in bytes.
const PAGE: u64 = 4096;

/// How many bytes of its stack a program uses here. It has 256 KiB.
const MUCH_STACK: usize = 200 << 10;

impl Helper {
    /// Checks what the page of the process server says about the start of a program.
    pub fn look_around(&mut self) {
        let here = 0_u8;
        let stack = black_box(&raw const here).addr() as u64;
        assert!((STACK_START..STACK_END).contains(&stack));
        let mut much = [1_u8; MUCH_STACK];
        let sum: usize = black_box(&mut much).iter().copied().map(usize::from).sum();
        assert_eq!(sum, MUCH_STACK);

        assert!(!SystemCalls.is_empty(ROOT_SLOT));
        for slot in 2..=LAST_SLOT.raw() {
            assert!(
                SystemCalls.is_empty(SlotName::from_raw(slot)),
                "slot {slot}"
            );
        }
        // There is no slot after the last one.
        let after = SlotName::from_raw(LAST_SLOT.raw() + 1);
        assert_eq!(kernel::move_cap(after, after), Err(abi::Error::InvalidSlot));

        // If two programs shared these Pages, the second one would find what the first one
        // has written.
        assert_eq!(WITH_VALUE.swap(7, Ordering::Relaxed), 42);
        let changed = |number: &AtomicU64| number.swap(7, Ordering::Relaxed) != 0;
        assert!(!EMPTY.iter().any(changed));

        // Each capability has exactly the rights that the page names.
        let nothing = kernel::Message::default();
        let missing = Err(abi::Error::MissingRight);
        assert_eq!(kernel::recv(ROOT_SLOT, 0, 0).map(drop), missing);
        let notification = self.root.make_notification(&mut self.slots).unwrap();
        assert_eq!(kernel::signal(notification), Ok(()));
        assert_eq!(kernel::wait(notification), Ok(1));
        let reply = self.root.make_reply(&mut self.slots).unwrap();
        assert_eq!(kernel::reply(reply, nothing), Err(abi::Error::NoCaller));
    }

    /// Uses more memory than the program had at first, until its limit.
    pub fn reach_limit(&mut self, limit: u64) {
        let root = self.root;
        let before = root.usage().unwrap();
        assert_eq!(before.limit.get(), limit);

        // 400 KB from the heap, which is more than file and stack together have free.
        let numbers: Vec<u64> = (0..50_000).collect();
        assert!(root.usage().unwrap().used >= before.used + 98);

        let mut pages = Vec::with_capacity(limit as usize);
        let refused = loop {
            match root.map(1, Access::ReadWrite) {
                Ok(page) => pages.push(page),
                Err(refused) => break refused,
            }
        };
        assert_eq!(refused, failure(Error::LimitReached));
        assert_eq!(root.usage().unwrap().used, limit);
        assert!(pages.len() > 10, "the limit is too small for this test");
        // The heap gets nothing more either, and says so.
        assert!(Vec::<u8>::new().try_reserve_exact(1 << 20).is_err());

        // Everything from before can be used.
        for (page, number) in pages.iter().zip(1_u64..) {
            assert_eq!(page.write(PAGE - 8, &number.to_le_bytes()), Ok(()));
        }
        for (page, number) in pages.iter().zip(1_u64..) {
            let mut copy = [0; 8];
            assert_eq!(page.read(PAGE - 8, &mut copy), Ok(()));
            assert_eq!(u64::from_le_bytes(copy), number);
        }
        assert!(numbers.into_iter().eq(0..50_000));

        // What is given back can be had again.
        let count = pages.len();
        for page in pages.drain(..) {
            root.unmap(page).unwrap();
        }
        let again = (0..count).map(|_| root.map(1, Access::ReadWrite));
        assert_eq!(again.filter(Result::is_ok).count(), count);
    }

    /// Maps all free RAM, and writes to each Page. Then it reads all of them. Returns how many
    /// there were.
    pub fn take_all_ram(&mut self) -> u64 {
        let all = orders::take_all_ram(&self.root);
        let mut number = 1_u64..;
        for range in &all {
            for page in 0..range.pages() {
                // First it must be empty, although other programs have used this RAM.
                let mut start = [1; 8];
                range.read(page * PAGE, &mut start).unwrap();
                assert_eq!(start, [0; 8]);
                let number = number.next().unwrap().to_le_bytes();
                range.write(page * PAGE, &number).unwrap();
                range.write(page * PAGE + PAGE - 8, &number).unwrap();
            }
        }
        let mut number = 1_u64..;
        for range in &all {
            for page in 0..range.pages() {
                let number = number.next().unwrap().to_le_bytes();
                let mut copy = [0; 8];
                range.read(page * PAGE, &mut copy).unwrap();
                assert_eq!(copy, number);
                range.read(page * PAGE + PAGE - 8, &mut copy).unwrap();
                assert_eq!(copy, number);
            }
        }
        count_pages(&all)
    }

    /// Adds 1 to a number that `init` shares.
    pub fn count_up(&mut self) {
        let shared = self.map_shared();
        let mut number = [0; 8];
        shared.read(0, &mut number).unwrap();
        let next = u64::from_le_bytes(number) + 1;
        shared.write(0, &next.to_le_bytes()).unwrap();
    }

    /// Tries to change what it may only read.
    pub fn write_to_read_only(&mut self) {
        let shared = self.map_shared();
        assert_eq!(shared.access(), Access::Read);
        assert_eq!(shared.read(0, &mut [0]), Ok(()));
        // The runtime would refuse it. Here, the processor has to.
        crate::forbidden::write(shared.address().get());
    }

    /// Maps what `init` shares, at a fixed address. The number comes by post.
    pub fn map_shared(&mut self) -> runtime::root::Mapping {
        let [share, _] = self.fetch();
        self.root
            .map_shared(share, Address::new(SHARED_AT))
            .unwrap()
    }

    /// Asks for everything about a program with which it has nothing to do.
    pub fn ask_about_stranger(&mut self, stranger: u64) {
        let root = self.root;
        let not_found = failure(Error::NotFound);
        let page = root.map(1, Access::ReadWrite).unwrap();
        // `init` has created this program, but is neither its client nor its server.
        let init = ProgramNumber::INIT.get();
        // The last one has never existed.
        for number in [stranger, init, ProgramNumber::MAX] {
            let program = ProgramNumber::new(number).unwrap();
            assert_eq!(root.watch(program), Err(not_found), "{program:?}");
            let access = protocol::memory::SharedAccess::Read;
            assert_eq!(root.share(&page, access, program), Err(not_found));
            assert_eq!(root.stop(program), Err(not_found));
            assert_eq!(root.wait(program), Err(not_found));
            // This one never says whether there is such a program.
            assert_eq!(root.unwatch(program), Ok(()));
        }
        // Shares of others. Some of these numbers exist.
        for share in 0..100 {
            assert_eq!(root.map_shared(share, None).unwrap_err(), not_found);
        }
    }
}
