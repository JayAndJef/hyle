//! Programs that do something forbidden.

use core::ops::Range;

use example::capitals;
use orders::Order;
use protocol::ProgramNumber;
use protocol::memory::{ARCHIVE_START, CHOICE_START, STACK_END, STACK_START};
use protocol::programs::{Crash, Ending};

use crate::{Init, passed};

/// Where the code of every program starts.
const CODE: u64 = 0x40_0000;

/// The start of the empty Page below the stack.
const BELOW_STACK: u64 = STACK_START - 4096;

impl Init {
    /// Waits for a program, which must have crashed.
    fn wait_for_crash(&self, program: ProgramNumber) -> Crash {
        let ending = self.root.wait(program);
        let Ok(Ending::Crashed(crash)) = ending else {
            panic!("{ending:?}");
        };
        crash
    }

    /// Runs a helper that must end with this fault, which has no address.
    pub fn expect_fault(&self, order: Order, fault: u8) {
        let crash = self.wait_for_crash(self.start(order));
        assert_eq!((crash.fault(), crash.address()), (fault, None));
        assert!(crash.instruction() > CODE);
    }

    /// Waits for a program that must have wanted one of these addresses.
    pub fn expect_forbidden(&self, program: ProgramNumber, addresses: Range<u64>) {
        let crash = self.wait_for_crash(program);
        // For every other fault, there is no address.
        let address = crash.address().unwrap();
        assert!(addresses.contains(&address), "{address:#x}");
    }

    /// Runs helpers that crash in different ways, while others go on.
    pub fn crash(&mut self) {
        let bystander = self.start(Order::Fetch);
        let example = self.connect(example::SERVICE);
        let buffer = example.open_buffer(&self.root, capitals::NUMBER).unwrap();
        for (order, address, length) in [
            (Order::Read(0), 0, 1),
            // Its own stack and the archive of `init` are near, but not there.
            (Order::Read(BELOW_STACK), BELOW_STACK, 1),
            (Order::Read(STACK_END), STACK_END, 1),
            (Order::Read(ARCHIVE_START), ARCHIVE_START, 1),
            // `init` has memory at this address, and the helper has not.
            (Order::Read(CHOICE_START), CHOICE_START, 1),
            (Order::Write(CODE), CODE, 1),
            (Order::Jump(STACK_END - 64), STACK_END - 64, 1),
            (Order::OverflowStack, BELOW_STACK, 4096),
        ] {
            self.expect_forbidden(self.start(order), address..address + length);
            buffer.write(0, b"Hyle!").unwrap();
            let converted = example.ask(&capitals::Request::Convert { length: 5 });
            let changed = 3;
            assert_eq!(converted, Ok(capitals::Answer::Convert { changed }));
        }
        self.expect_fault(Order::Invalid, 6);
        self.send(bystander, [5, 0]);
        self.expect(bystander, 5);
        self.root.unmap(buffer).unwrap();
        self.hang_up(&example);
        passed!("8 forbidden accesses end a program with the right address, and no other");
    }
}
