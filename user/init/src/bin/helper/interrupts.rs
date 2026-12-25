//! A small driver for the old PC timer, with what `init` has given to this program.

use abi::{SlotName, rights};
use orders::{INTERRUPTS, TIMER, TIMER_PORT, TIMER_PORTS, name, post};
use protocol::programs::{INTERRUPT_SLOTS, PORTS_SLOT, ROOT_SLOT};
use runtime::kernel;

use crate::Helper;

/// The bit of the timer in the Notification. It is not the one that a signal without a badge
/// sets.
const TICK: u64 = 4;

/// How many ticks the driver serves.
const TICKS: usize = 10;

/// From which number the timer counts down for each tick. It counts 1,193,182 times per second,
/// so these are 500 ticks per second.
const COUNT: u64 = 2386;

/// Lets the timer fire again and again.
fn start_timer() {
    for (port, value) in [
        // The first channel fires again and again, from a number of two bytes.
        (TIMER_PORT + TIMER_PORTS - 1, 0x34),
        (TIMER_PORT, COUNT & 0xff),
        (TIMER_PORT, COUNT >> 8),
    ] {
        assert_eq!(kernel::port_out(PORTS_SLOT, port, 1, value), Ok(()));
    }
}

impl Helper {
    /// Checks that each slot holds its interrupt and no other, and lends that of the timer to the
    /// post. Then it hears the timer several times.
    ///
    /// If no tick comes, this program waits for ever, and `init` too.
    pub fn hear_timer(&mut self) {
        for (slot, own) in INTERRUPT_SLOTS.into_iter().zip(INTERRUPTS) {
            for number in INTERRUPTS {
                let expected = if number == own {
                    Ok(())
                } else {
                    Err(abi::Error::OutOfRange)
                };
                // Without a connection, this does nothing.
                let served = kernel::acknowledge(slot, number);
                assert_eq!(served, expected, "{slot:?} {number}");
            }
        }

        let [timer, ..] = INTERRUPT_SLOTS;
        let post = self.root.connect(name(post::SERVICE), &mut self.slots);
        let post = post.unwrap();
        let lent = post.ask(&post::Request::LendTimer(timer));
        assert_eq!(lent, Ok(post::Answer::LendTimer));
        let has_it = post.ask(&post::Request::HasTimer);
        assert_eq!(has_it, Ok(post::Answer::HasTimer(true)));

        let notification = self.root.make_notification(&mut self.slots).unwrap();
        let ticks = self.slots.take().unwrap();
        let copied = kernel::copy(notification, ticks, rights::WRITE, TICK);
        assert_eq!(copied, Ok(()));
        assert_eq!(kernel::bind(timer, TIMER, ticks.raw()), Ok(()));
        start_timer();
        for _ in 0..TICKS {
            assert_eq!(kernel::wait(notification), Ok(TICK));
            assert_eq!(kernel::acknowledge(timer, TIMER), Ok(()));
        }
        // It ends as a driver that has crashed: the timer goes on, and the last tick is not
        // served. The next driver must hear the timer all the same.
        assert_eq!(kernel::wait(notification), Ok(TICK));
    }

    /// Tries to connect the timer through every slot in which an interrupt could be, and through
    /// the only capability that this program has got.
    pub fn bind_nothing(&mut self) {
        let notification = self.root.make_notification(&mut self.slots).unwrap();
        let bind = |slot: SlotName| kernel::bind(slot, TIMER, notification.raw());
        for slot in INTERRUPT_SLOTS {
            assert_eq!(bind(slot), Err(abi::Error::EmptySlot), "{slot:?}");
        }
        assert_eq!(bind(ROOT_SLOT), Err(abi::Error::WrongKind));
    }
}
