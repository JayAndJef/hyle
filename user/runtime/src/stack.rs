//! A larger stack, for a program that needs more than the 256 KiB from the root program.
//!
//! Every program pays for its stack, so the usual one is small. Only a program that uses code
//! with large local variables, such as a file system from others, gets another one by itself.

use core::arch::asm;
use core::ptr::NonNull;

use protocol::memory::{Access, Address, MAP_END, PAGE_SIZE};
use protocol::{Argument, Error, Failure};

use crate::root::{Mapping, Root, RootCalls};

/// Calls `run` with a new stack of `pages` Pages, and returns what it returns.
///
/// The new stack lies at the end of all addresses for `map`. The root program looks for free
/// addresses from the other end, so nothing is below the stack unless this program has mapped it
/// there itself. So using too much stack ends the program, as with the usual one.
///
/// The memory stays afterwards.
///
/// # Errors
/// Those of [`Root::map_at`]. `run` has not been called then.
///
/// # Examples
/// ```no_run
/// use runtime::root::Root;
/// use runtime::stack::with_stack;
///
/// // 1 MiB.
/// let sum = with_stack(Root::new(), 256, || [1_u8; 500_000].iter().map(|one| u64::from(*one)).sum());
/// assert_eq!(sum, Ok(500_000_u64));
/// ```
pub fn with_stack<T, C: RootCalls>(
    root: Root<C>,
    pages: u64,
    run: impl FnOnce() -> T,
) -> Result<T, Failure> {
    let size = pages.checked_mul(PAGE_SIZE);
    let start = size.and_then(|size| MAP_END.checked_sub(size));
    let start = start.and_then(Address::new);
    let start = start.ok_or(Error::InvalidArgument(Argument::Word2))?;
    let memory = root.map_at(start, pages, Access::ReadWrite)?;
    // The value gives nobody else the memory, and dropping it does not give it back.
    call_with(&memory, run).ok_or(Failure::Malformed)
}

/// What one side of the switch leaves for the other.
struct Job<F, T> {
    /// What to call.
    run: Option<F>,
    /// What it has returned.
    result: Option<T>,
}

/// Calls the function of a job. It runs on the new stack.
///
/// # Safety
/// `job` must point to a job that nobody else uses meanwhile.
unsafe extern "C" fn carry_out<F: FnOnce() -> T, T>(job: *mut Job<F, T>) {
    // SAFETY: as the caller promises.
    let job = unsafe { &mut *job };
    job.result = job.run.take().map(|run| run());
}

/// Calls `run` with this memory as the stack. Nobody else may know the memory. The result is never
/// missing, because `carry_out` stores it before it returns.
fn call_with<F: FnOnce() -> T, T>(memory: &Mapping, run: F) -> Option<T> {
    let start: NonNull<u8> = memory.start();
    // SAFETY: this is the end of the same memory.
    let end = unsafe { start.add(memory.size()) };
    let mut job = Job {
        run: Some(run),
        result: None,
    };
    // SAFETY: `end` is a multiple of 4,096, as `call` expects at least one of 16. All bytes below
    // it can be written, and only this call uses them. `carry_out` keeps `r12`, because every C
    // function does, so the old stack comes back. A panic ends the program, or stops at
    // `carry_out`, and never goes on here. `job` is on the old stack, which nobody changes
    // meanwhile.
    unsafe {
        asm!(
            "mov r12, rsp",
            "mov rsp, {end}",
            "call {carry_out}",
            "mov rsp, r12",
            end = in(reg) end.as_ptr(),
            carry_out = sym carry_out::<F, T>,
            in("rdi") &raw mut job,
            out("r12") _,
            clobber_abi("C"),
        );
    }
    job.result
}
