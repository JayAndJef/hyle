//! The second Thread of the root program, which wakes the first one for work that is left.
//!
//! The first Thread waits for messages. So somebody has to send one if a family of programs
//! has to be cleaned up. The cleaner does nothing but that. Its request is answered after a
//! step, or kept until there is work. The Endpoint serves messages in the order in which they
//! came, so all requests that wait already get their turn between two steps.
//!
//! Programs with the same priority that compute send no messages. They get their turn because
//! the cleaner gives up its own after a few steps.
//!
//! It uses no memory but its own stack, and nothing that the first Thread changes.

use abi::{BootInfo, SlotName, object, rights};
use protocol::programs::Priority;
use protocol::{Badge, ThreadNumber};
use root::programs;
use runtime::kernel::{self, Message};

use crate::supply::Supply;
use crate::window::Once;
use root::slots::{CLEANER, CLEANER_CALL, CLEANER_FAULT, ENDPOINT};

/// After how many steps it lets others of its priority run.
///
/// The time of a step counts for the root program. So without this, the cleaner's own turn
/// would last for thousands of steps. A step frees up to 256 Pages, which takes less than a
/// millisecond, so this is about as long as the turn of any other program.
const STEPS: u32 = 16;

/// How large its stack is. It is enough to print a message about a mistake.
const STACK_SIZE: usize = 16 * 1024;

/// Its stack. A function expects it at a multiple of 16.
#[repr(align(16))]
struct Stack([u8; STACK_SIZE]);

/// The only one.
static STACK: Once<Stack> = Once::new(Stack([0; STACK_SIZE]));

/// Asks for the next step, again and again.
extern "C" fn clean(_: u64) -> ! {
    loop {
        for _ in 0..STEPS {
            let answer = kernel::call_endpoint(CLEANER_CALL, Message::default(), 0);
            assert!(answer.is_ok(), "the cleaner is not heard: {answer:?}");
        }
        kernel::yield_now();
    }
}

/// Makes the Thread and starts it. It sends its first request as soon as the caller waits for
/// messages.
pub fn start(supply: &mut Supply) {
    supply.make(object::THREAD, 11, 1, CLEANER);
    let thread = ThreadNumber::default();
    let program = programs::CLEANER;
    let fault = Badge::Fault { program, thread }.raw();
    let stack = STACK.take().map(|stack| stack.0.as_mut_ptr_range().end);
    // As `call` leaves it: a multiple of 16 minus the 8 bytes of the return address.
    let top = stack.map_or(0, |end| end.expose_provenance().saturating_sub(8));
    let entry: extern "C" fn(u64) -> ! = clean;
    #[expect(
        clippy::as_conversions,
        reason = "there is no other way for a function"
    )]
    let entry = (entry as *const ()).expose_provenance();
    let call = Badge::Request(program).raw();
    let result = kernel::copy(ENDPOINT, CLEANER_CALL, rights::WRITE, call)
        .and_then(|()| kernel::copy(ENDPOINT, CLEANER_FAULT, rights::WRITE, fault))
        .and_then(|()| kernel::attach(CLEANER, 1, SlotName::own(BootInfo::TABLE)))
        .and_then(|()| kernel::attach(CLEANER, 2, SlotName::own(BootInfo::ADDRESS_SPACE)))
        .and_then(|()| kernel::attach(CLEANER, 3, CLEANER_FAULT))
        .and_then(|()| kernel::set_priority(CLEANER, Priority::INIT.get()))
        .and_then(|()| kernel::set_registers(CLEANER, number(entry), number(top), 0))
        .and_then(|()| kernel::start(CLEANER));
    assert_eq!(result, Ok(()), "the cleaner cannot start");
}

/// Turns an address into 64 bits.
fn number(address: usize) -> u64 {
    u64::try_from(address).unwrap_or(0)
}

/// Changes how urgent the work is for which it asks.
pub fn set_priority(priority: Priority) {
    let result = kernel::set_priority(CLEANER, priority.get());
    assert_eq!(result, Ok(()), "the cleaner has no priority");
}
