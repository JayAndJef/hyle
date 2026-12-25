//! Starting and ending programs.

use alloc::vec::Vec;
use core::arch::x86_64::__cpuid_count;

use orders::{BORROWED_CODE, CHANGED_MARK, LIMIT, MARK, Order, failure, post};
use protocol::Error;
use protocol::memory::Limit;
use protocol::programs::{Ending, Priority};
use runtime::root::{Settings, StartError};

use crate::{HELPER, Init, passed};

/// How many programs run one after another.
const MANY: u64 = 100;

impl Init {
    /// A helper checks its own start.
    pub fn look_around(&self) {
        // The second one could find what the first one has left.
        for _ in 0..2 {
            self.run(Order::LookAround);
        }
        passed!("a program starts with a stack, empty variables and slot 1 only");
    }

    /// Starts 100 programs from the archive, and one that is not there.
    /// Returns how many Pages `init` can map afterwards.
    pub fn start_many(&self) -> u64 {
        // The heap must not grow between the two measurements, so all of this comes first.
        let mut changed = Vec::from(self.helper);
        let mark = MARK.to_le_bytes();
        let mut places = changed.windows(8).enumerate();
        let place = places.position(|(_, bytes)| bytes == mark).unwrap();
        changed[place..place + 8].copy_from_slice(&CHANGED_MARK.to_le_bytes());
        let mut numbers = Vec::with_capacity(MANY as usize + 1);
        let ram = self.free_ram();
        let used = self.root.usage().unwrap().used;

        for code in 0..MANY {
            let program = self.start(Order::Exit(code));
            numbers.push(program.get());
            self.expect(program, code);
        }
        self.expect(self.start(Order::ExitWithMark), MARK);
        let loaded = self.load(&changed, LIMIT, HELPER, &[]).unwrap();
        let order = Order::ExitWithMark.encode();
        assert_eq!(self.root.begin(loaded.program, loaded.start, order), Ok(()));
        self.expect(loaded.program, CHANGED_MARK);

        assert_eq!(self.root.usage().unwrap().used, used);
        // No number comes twice.
        numbers.sort_unstable();
        assert!(numbers.is_sorted_by(|one, next| one < next));
        passed!("{MANY} programs from the archive, and one changed in memory");
        let ram_after = self.free_ram();
        assert!(ram_after >= ram, "{ram} Pages before, {ram_after} after");
        passed!("afterwards, usage is the same, and as much memory can be mapped");
        ram_after
    }

    /// Waits for whichever program ends first.
    pub fn wait_for_first(&mut self) {
        let exited = |code| Ending::Exited { code };
        let [first, second] = [(); 2].map(|()| self.start(Order::Fetch));
        // The one with the higher number ends first, so that the numbers do not decide.
        self.send(second, [8, 0]);
        self.settle();
        self.send(first, [9, 0]);
        self.settle();
        assert_eq!(self.root.wait_for_any(), Ok((second, exited(8))));
        assert_eq!(self.root.wait_for_any(), Ok((first, exited(9))));

        // This one has not even run yet, because its priority is lower. So the answer comes
        // later. The post and the log server go on.
        let last = self.start(Order::Exit(10));
        assert_eq!(self.root.wait_for_any(), Ok((last, exited(10))));
        for program in [first, second, last] {
            let forgotten = self.root.wait(program);
            assert_eq!(forgotten, Err(failure(Error::NotFound)));
        }
        passed!("whoever waits for any program hears first of the one that has ended first");
    }

    /// Lends the capability of a program to the post, which ends that program with it.
    pub fn lend_endpoint(&mut self) {
        // Its limit shows that the post has really asked for this program.
        let limit = LIMIT + 23;
        let program = self.start_with(Order::Lend, limit, HELPER);
        self.expect(program, BORROWED_CODE);
        let lent = self.ask_post(&post::Request::Lent);
        let expected = post::Answer::Lent {
            limit,
            is_gone: true,
        };
        assert_eq!(lent, expected);
        passed!("a borrowed Endpoint acts for its owner, and disappears with it");
    }

    /// Uses AVX-512, if the processor has it.
    pub fn use_avx512(&self) {
        // Without the permission, it is an invalid instruction on every processor.
        self.expect_fault(Order::UseAvx512, 6);
        let settings = Settings {
            limit: Limit::new(LIMIT).unwrap(),
            priority: Priority::new(HELPER).unwrap(),
            avx512: true,
            services: &[],
        };
        let order = Order::UseAvx512.encode();
        let started = self.root.start(self.helper, &settings, order);
        let has_xsave = __cpuid_count(1, 0).ecx & 1 << 27 != 0;
        let has_leaf_7 = __cpuid_count(0, 0).eax >= 7;
        if has_xsave && has_leaf_7 && __cpuid_count(7, 0).ebx & 1 << 16 != 0 {
            self.expect(started.unwrap(), 0);
            passed!("AVX-512 works in a program that may use it, and in no other");
        } else {
            let missing = StartError::Failed(failure(Error::NotFound));
            assert_eq!(started, Err(missing));
            runtime::println!("init: NOT TESTED: AVX-512, which this processor does not have");
        }
    }
}
