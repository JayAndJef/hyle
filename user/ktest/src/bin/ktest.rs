//! Tests the kernel from a program, on (virtual) hardware.
//!
//! `kcore` has its own tests for what each call does. These check that the calls
//! arrive there and come back, and that the program starts as specified.
#![no_std]
#![no_main]
#![expect(clippy::missing_panics_doc, reason = "a test fails by panicking")]

use abi::{BootInfo, Error, SlotName, rights};
use ktest::{kernel, program, say};

program!(main);

/// The numbers of object types, from the specification of `retype`.
const UNTYPED: u64 = 0;
/// A CapTable.
const CAP_TABLE: u64 = 1;
/// An Endpoint.
const ENDPOINT: u64 = 3;
/// A Page.
const PAGE: u64 = 7;

/// A slot far behind the ones in use at the start.
const FREE: u32 = 600;

/// A variable that starts with a value, to test loading.
static mut WITH_VALUE: u64 = 0x1234_5678;
/// A variable that starts as zero, to test clearing.
static mut ZERO: [u64; 1000] = [0; 1000];

/// Names a slot of this program's own table.
const fn own(index: u32) -> SlotName {
    SlotName::own(index)
}

/// Runs all tests.
fn main(info: &'static BootInfo) -> ! {
    say!("ktest: started");
    memory();
    boot_information(info);
    errors(info);
    objects();
    tables();
    long_calls();
    registers();
    say!("ktest: passed");
    kernel::debug_exit(true)
}

/// The program's variables hold what its file says, and can be changed.
fn memory() {
    let value = &raw mut WITH_VALUE;
    let zero = &raw const ZERO;
    // SAFETY: the program has one thread, and no reference to this exists.
    let old = unsafe { value.replace(7) };
    assert_eq!(old, 0x1234_5678);
    // SAFETY: as above.
    let new = unsafe { value.read() };
    assert_eq!(new, 7);
    // SAFETY: as above.
    let zero = unsafe { zero.read() };
    assert!(zero.iter().all(|word| *word == 0));
}

/// The boot information makes sense.
fn boot_information(info: &BootInfo) {
    assert_eq!(info.magic, BootInfo::MAGIC);
    assert!((info.slots + 1).is_power_of_two() && info.slots >= 511);
    let count = usize::try_from(info.untyped_count).unwrap_or(usize::MAX);
    let sizes = &info.untyped[..count];
    assert!(sizes.is_sorted_by(|a, b| a >= b), "not sorted by size");
    assert!(sizes.iter().all(|size| (12..48).contains(size)));
    let bytes: u64 = sizes.iter().map(|size| 1 << size).sum();
    say!("ktest: {count} Untypeds, {} MiB", bytes >> 20);
    assert!(bytes >> 20 >= 400, "most of the 512 MiB should be free");
}

/// Each kind of mistake gives the specified error.
fn errors(info: &BootInfo) {
    assert_eq!(kernel::raw(0), Err(Error::InvalidCall));
    assert_eq!(kernel::raw(999), Err(Error::InvalidCall));
    let untyped = own(BootInfo::FIRST_UNTYPED);
    let past_end = SlotName::from_raw(info.slots + 1);
    assert_eq!(kernel::delete(past_end), Err(Error::InvalidSlot));
    assert_eq!(kernel::delete(own(0)), Err(Error::InvalidSlot));
    let retype = |kind, size, count, target| kernel::retype(untyped, kind, size, count, target);
    assert_eq!(retype(8, 0, 1, own(FREE)), Err(Error::InvalidType));
    assert_eq!(retype(PAGE, 12, 1, own(FREE)), Err(Error::InvalidSize));
    assert_eq!(retype(PAGE, 0, 257, own(FREE)), Err(Error::InvalidCount));
    assert_eq!(retype(PAGE, 0, 1, own(1)), Err(Error::SlotInUse));
    let too_large = retype(UNTYPED, 47, 1, own(FREE));
    assert_eq!(too_large, Err(Error::NotEnoughRam));
    let copy = kernel::copy(untyped, own(FREE), rights::READ, 0);
    assert_eq!(copy, Err(Error::CannotCopy));
}

/// Objects can be made, shared, moved, deleted and taken back.
fn objects() {
    // The smallest Untyped, so that the first use has little to clear.
    let untyped = own(BootInfo::FIRST_UNTYPED);
    let block = own(FREE);
    assert_eq!(kernel::retype(untyped, UNTYPED, 16, 1, block), Ok(()));
    let [a, b, c, moved] = [1, 2, 3, 4].map(|offset| own(FREE + offset));
    assert_eq!(kernel::retype(block, ENDPOINT, 0, 2, a), Ok(()));
    assert_eq!(kernel::copy(a, c, rights::WRITE, 42), Ok(()));
    assert_eq!(kernel::copy(c, moved, 0, 43), Err(Error::InvalidBadge));
    assert_eq!(kernel::move_cap(c, moved), Ok(()));
    assert_eq!(kernel::move_cap(c, own(FREE + 5)), Err(Error::EmptySlot));
    assert_eq!(kernel::delete(b), Ok(()));
    assert_eq!(kernel::revoke(a), Ok(()));
    // The copy is gone, and its source is not.
    assert_eq!(kernel::copy(moved, c, 0, 0), Err(Error::EmptySlot));
    assert_eq!(kernel::copy(a, c, 0, 0), Ok(()));
    assert_eq!(kernel::revoke(untyped), Ok(()));
    assert_eq!(kernel::revoke(block), Err(Error::EmptySlot));
}

/// Slots of another table can be named.
fn tables() {
    let untyped = own(BootInfo::FIRST_UNTYPED);
    let table = own(FREE);
    assert_eq!(kernel::retype(untyped, CAP_TABLE, 10, 1, table), Ok(()));
    let inside = |index| SlotName::new(FREE, index);
    assert_eq!(kernel::retype(untyped, PAGE, 0, 3, inside(13)), Ok(()));
    let past_end = kernel::retype(untyped, PAGE, 0, 3, inside(14));
    assert_eq!(past_end, Err(Error::InvalidSlot));
    assert_eq!(kernel::move_cap(inside(13), own(FREE + 1)), Ok(()));
    assert_eq!(kernel::delete(table), Ok(()));
    assert_eq!(kernel::delete(inside(14)), Err(Error::EmptySlot));
    assert_eq!(kernel::delete(own(FREE + 1)), Ok(()));
}

/// Calls that the kernel must split into many runs finish.
fn long_calls() {
    let untyped = own(BootInfo::FIRST_UNTYPED);
    let table = own(FREE);
    // 2^20 bytes hold 16,383 slots, far more than one run may empty.
    assert_eq!(kernel::retype(untyped, CAP_TABLE, 20, 1, table), Ok(()));
    let inside = SlotName::new(FREE, 16_000);
    assert_eq!(kernel::retype(untyped, ENDPOINT, 0, 256, inside), Ok(()));
    assert_eq!(kernel::delete(table), Ok(()));
    assert_eq!(kernel::revoke(untyped), Ok(()));
    // Nothing is left, so the whole RAM can become one object again.
    assert_eq!(kernel::retype(untyped, PAGE, 0, 1, table), Ok(()));
    assert_eq!(kernel::revoke(untyped), Ok(()));
}

/// A system call changes only the registers that it may change.
fn registers() {
    let mut values: [u64; 6] = [11, 12, 13, 14, 15, 16];
    // SAFETY: the kernel has no call 0, so this only enters and leaves it. The
    // assembly code gives `rbx` and `rbp` their old values back.
    unsafe {
        core::arch::asm!(
            "push rbx",
            "push rbp",
            "mov rbx, 21",
            "mov rbp, 22",
            "xor eax, eax",
            "syscall",
            "mov r8, rbx",
            "mov r9, rbp",
            "pop rbp",
            "pop rbx",
            inout("r12") values[0],
            inout("r13") values[1],
            inout("r14") values[2],
            inout("r15") values[3],
            inout("r8") values[4],
            inout("r9") values[5],
            out("rax") _,
            out("rcx") _,
            out("r11") _,
        );
    };
    assert_eq!(values, [11, 12, 13, 14, 21, 22]);
}
