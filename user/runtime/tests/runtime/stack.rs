//! Running on another stack.

use protocol::memory::MAP_END;
use protocol::{Argument, Error, Failure};
use runtime::root::Root;
use runtime::stack::with_stack;
use runtime::stand_in::StandIn;

/// Returns an address in the stack of the caller.
#[inline(never)]
fn here() -> usize {
    let local = 0_u8;
    std::hint::black_box(&raw const local).addr()
}

/// Uses about `count` KiB of stack.
#[inline(never)]
fn dive(count: u64) -> u64 {
    let block = std::hint::black_box([1_u8; 1024]);
    let deeper = if count > 1 { dive(count - 1) } else { 0 };
    deeper + u64::from(block[512])
}

#[test]
fn a_function_runs_on_the_new_stack() {
    let root = StandIn::root();
    let client = Root::with_calls(root.client(5));
    let old = here();
    let (text, number) = (String::from("kept"), 7.5);
    let result = with_stack(client, 256, || {
        let new = here();
        // Far more than 256 KiB. The numbers and the text come from the old stack.
        assert_eq!(dive(500), 500);
        (new, format!("{text} {number}"), number * 2.0)
    });
    let (new, joined, doubled) = result.unwrap();
    assert!(old.abs_diff(new) > 1 << 20, "{old:#x} {new:#x}");
    assert_eq!((joined.as_str(), doubled), ("kept 7.5", 15.0));
    // The old stack is back.
    assert!(old.abs_diff(here()) < 1 << 16);
    assert_eq!((text.as_str(), number), ("kept", 7.5));
}

#[test]
fn the_new_stack_lies_at_the_end() {
    let root = StandIn::root();
    let client = Root::with_calls(root.client(5));
    assert_eq!(with_stack(client, 16, || 1), Ok(1));
    // The memory stays, so nothing else fits there.
    let again = with_stack(client, 1, || panic!("there is no memory for it"));
    let expected: Result<(), _> = Err(Failure::Error(Error::AlreadyExists));
    assert_eq!(again, expected);
    let last = protocol::memory::Address::new(MAP_END - 17 * 4096).unwrap();
    let below = client.map_at(last, 1, protocol::memory::Access::Read);
    assert_eq!(below.unwrap().address(), last);
}

#[test]
fn a_size_that_makes_no_sense_is_refused() {
    let root = StandIn::root();
    let client = Root::with_calls(root.client(5));
    let wrong = Err(Failure::Error(Error::InvalidArgument(Argument::Word2)));
    for pages in [0, MAP_END / 4096 + 1, u64::MAX] {
        assert_eq!(with_stack(client, pages, || ()), wrong, "{pages}");
    }
}
