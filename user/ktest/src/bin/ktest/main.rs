//! Tests the kernel from a program, on (virtual) hardware.
//!
//! A turn can end between any two instructions, so no test may depend on when.
//!
//! `kcore` has its own tests for what each call does. These check that the calls
//! arrive there and come back, and that the program starts as specified.
#![no_std]
#![no_main]
#![expect(
    clippy::missing_panics_doc,
    clippy::panic,
    reason = "a test fails by panicking"
)]

use abi::{BootInfo, Error, Screen, SlotName, UntypedBlock, object, rights};
use archive::Archive;
use ktest::{kernel, kit, program, say};

mod devices;
mod iommu;
mod maps;
mod messages;
mod servers;
mod shares;
mod threads;
mod timer;
mod untrusted;
mod vectors;

program!(main);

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
    addresses(info);
    computer(info);
    read_archive(info);
    errors(info);
    objects();
    tables();
    long_calls();
    registers();
    maps::run(info);
    threads::run(info);
    messages::run();
    servers::run();
    shares::run(info);
    devices::run(info);
    iommu::run(info);
    timer::run(info);
    vectors::run(info);
    let forgetting = untrusted::run(info);
    // Whoever starts this must see what kind of computer it was.
    say!("ktest: passed {}{forgetting}", iommu::Kind::of(info));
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
    let blocks = &info.untyped[..count];
    assert!(blocks.is_sorted_by(|a, b| a.size >= b.size), "not sorted");
    let bytes: u64 = blocks.iter().map(|block| 1 << block.size).sum();
    say!("ktest: {count} Untypeds, {} MiB", bytes >> 20);
    assert!(bytes >> 20 >= 400, "most of the 512 MiB should be free");
}

/// The Untypeds of RAM and of device memory are where they can be, and the rest of the
/// boot information is 0.
fn addresses(info: &BootInfo) {
    let (ram, no_ram) = info.untyped.split_at(info.untyped_count as usize);
    let (devices, no_devices) = info.devices.split_at(info.device_count as usize);
    let end = |block: &UntypedBlock| block.start + (1 << block.size);
    for (index, block) in ram.iter().chain(devices).enumerate() {
        assert!((12..48).contains(&block.size), "{block:?}");
        assert!(block.start.is_multiple_of(1 << block.size), "{block:?}");
        for other in ram.iter().chain(devices).skip(index + 1) {
            let is_apart = end(block) <= other.start || end(other) <= block.start;
            assert!(is_apart, "{block:?} overlaps {other:?}");
        }
    }
    assert!(devices.is_sorted_by_key(|block| block.start));
    let mut unused = no_ram.iter().chain(no_devices);
    assert!(unused.all(|block| *block == UntypedBlock::default()));

    let start = &raw const *info as usize;
    for offset in (size_of::<BootInfo>()..BootInfo::SPACE).step_by(8) {
        let word = (start + offset) as *const u64;
        // SAFETY: the kernel has mapped two Pages here, and nobody writes to them.
        assert_eq!(unsafe { word.read_volatile() }, 0, "byte {offset}");
    }
}

/// What the boot information says about the archive, the clock and the screen makes
/// sense.
fn computer(info: &BootInfo) {
    assert_eq!(info.archive == 0, info.archive_size == 0);
    assert!(info.archive.is_multiple_of(4096));
    say!("ktest: the archive has {} bytes", info.archive_size);

    assert_ne!(info.clock_rate, 0);
    assert!(info.clock_is_steady <= 1);

    // QEMU's `q35` always has them. The settings of the first device start with its maker,
    // which is Intel.
    let pci = &info.pci;
    say!("ktest: {pci:x?}");
    assert_eq!((pci.first_bus, pci.bus_count), (0, 256));
    let end = pci.address + pci.bus_count * (1 << 20);
    let mut blocks = info.devices[..info.device_count as usize].iter();
    let is_there =
        blocks.any(|block| block.start <= pci.address && end <= block.start + (1 << block.size));
    assert!(is_there, "no device memory at {:#x}", pci.address);

    let screen = &info.screen;
    // QEMU always has one.
    assert_ne!(*screen, Screen::default(), "the screen is missing");
    say!("ktest: {screen:?}");
    let colours = [
        (screen.red_shift, screen.red_size),
        (screen.green_shift, screen.green_size),
        (screen.blue_shift, screen.blue_size),
    ];
    for (shift, size) in colours {
        assert!(size > 0 && shift + size <= screen.bits_per_pixel);
    }
    assert!(screen.width > 0 && screen.height > 0);
    assert!(screen.row_size * 8 >= screen.width * screen.bits_per_pixel);
    // Only the smallest Untypeds can be left out, and in QEMU the screen lies in large
    // ones.
    let devices = &info.devices[..info.device_count as usize];
    let last = screen.address + screen.height * screen.row_size - 1;
    for address in [screen.address, last] {
        let mut blocks = devices.iter();
        let is_there = blocks.any(|block| address >> block.size == block.start >> block.size);
        assert!(is_there, "no device memory at {address:#x}");
    }
}

/// The archive holds the files that `xtask` has put there.
fn read_archive(info: &BootInfo) {
    assert_ne!(info.archive, 0, "the bootloader has loaded no archive");
    let start = info.archive as *const u8;
    // SAFETY: the kernel has mapped so many bytes there, and nobody writes to them.
    let bytes = unsafe { core::slice::from_raw_parts(start, info.archive_size as usize) };
    let archive = match Archive::new(bytes) {
        Ok(archive) => archive,
        Err(rule) => panic!("the archive is damaged: {rule:?}"),
    };
    assert_eq!(archive.files().count(), 2);
    assert_eq!(archive.file("hello"), Some(&b"Hello, locOS!"[..]));
    let numbers = archive.file("numbers").unwrap_or_default();
    assert_eq!(numbers.len(), 10_000);
    // No two Pages of this file are the same, so a wrong one would be noticed.
    let mut expected = (0..251_u8).cycle();
    assert!(numbers.iter().all(|byte| Some(*byte) == expected.next()));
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
    assert_eq!(retype(10, 0, 1, own(FREE)), Err(Error::InvalidType));
    assert_eq!(
        retype(object::PAGE, 12, 1, own(FREE)),
        Err(Error::InvalidSize)
    );
    assert_eq!(
        retype(object::PAGE, 0, 257, own(FREE)),
        Err(Error::InvalidCount)
    );
    assert_eq!(retype(object::PAGE, 0, 1, own(1)), Err(Error::SlotInUse));
    let too_large = retype(object::UNTYPED, 47, 1, own(FREE));
    assert_eq!(too_large, Err(Error::NotEnoughRam));
    let copy = kernel::copy(untyped, own(FREE), rights::READ, 0);
    assert_eq!(copy, Err(Error::CannotCopy));
}

/// Objects can be made, shared, moved, deleted and taken back.
fn objects() {
    let untyped = own(BootInfo::FIRST_UNTYPED);
    let block = own(FREE);
    assert_eq!(
        kernel::retype(untyped, object::UNTYPED, 16, 1, block),
        Ok(())
    );
    let [a, b, c, moved] = [1, 2, 3, 4].map(|offset| own(FREE + offset));
    assert_eq!(kernel::retype(block, object::ENDPOINT, 0, 2, a), Ok(()));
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
    assert_eq!(
        kernel::retype(untyped, object::CAP_TABLE, 10, 1, table),
        Ok(())
    );
    let inside = |index| SlotName::new(FREE, index);
    assert_eq!(
        kernel::retype(untyped, object::PAGE, 0, 3, inside(13)),
        Ok(())
    );
    let past_end = kernel::retype(untyped, object::PAGE, 0, 3, inside(14));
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
    assert_eq!(
        kernel::retype(untyped, object::CAP_TABLE, 20, 1, table),
        Ok(())
    );
    let inside = SlotName::new(FREE, 16_000);
    assert_eq!(
        kernel::retype(untyped, object::ENDPOINT, 0, 256, inside),
        Ok(())
    );
    assert_eq!(kernel::delete(table), Ok(()));
    assert_eq!(kernel::revoke(untyped), Ok(()));
    // Nothing is left, so the whole RAM can become one object again.
    assert_eq!(kernel::retype(untyped, object::PAGE, 0, 1, table), Ok(()));
    assert_eq!(kernel::revoke(untyped), Ok(()));
}

/// How many registers a program has, with the flags as the last one.
const REGISTERS: usize = 17;
/// The place of `rax` in [`VALUES`].
const RAX: usize = 0;
/// The place of `rcx`.
const RCX: usize = 2;
/// The place of `r11`.
const R11: usize = 11;

/// The registers before and after [`call_with_values`]: `rax`, `rbx`, `rcx`,
/// `rdx`, `rsi`, `rdi`, `rbp`, `rsp`, `r8` to `r15`, and the flags.
static mut VALUES: [u64; REGISTERS] = [0; REGISTERS];

/// Holds the real stack pointer while [`call_with_values`] uses another one.
static mut STACK: u64 = 0;

/// Loads all registers from [`VALUES`], makes a system call, and stores them
/// there again.
#[unsafe(naked)]
extern "C" fn call_with_values() {
    core::arch::naked_asm!(
        "push rbx", "push rbp", "push r12", "push r13", "push r14", "push r15",
        "mov [rip + {stack}], rsp",
        "mov rax, [rip + {values}]",
        "mov rbx, [rip + {values} + 8]",
        "mov rcx, [rip + {values} + 16]",
        "mov rdx, [rip + {values} + 24]",
        "mov rsi, [rip + {values} + 32]",
        "mov rdi, [rip + {values} + 40]",
        "mov rbp, [rip + {values} + 48]",
        "mov r8, [rip + {values} + 64]",
        "mov r9, [rip + {values} + 72]",
        "mov r10, [rip + {values} + 80]",
        "mov r11, [rip + {values} + 88]",
        "mov r12, [rip + {values} + 96]",
        "mov r13, [rip + {values} + 104]",
        "mov r14, [rip + {values} + 112]",
        "mov r15, [rip + {values} + 120]",
        "push qword ptr [rip + {values} + 128]",
        "popfq",
        "mov rsp, [rip + {values} + 56]",
        "syscall",
        "mov [rip + {values}], rax",
        "mov [rip + {values} + 8], rbx",
        "mov [rip + {values} + 16], rcx",
        "mov [rip + {values} + 24], rdx",
        "mov [rip + {values} + 32], rsi",
        "mov [rip + {values} + 40], rdi",
        "mov [rip + {values} + 48], rbp",
        "mov [rip + {values} + 56], rsp",
        "mov [rip + {values} + 64], r8",
        "mov [rip + {values} + 72], r9",
        "mov [rip + {values} + 80], r10",
        "mov [rip + {values} + 88], r11",
        "mov [rip + {values} + 96], r12",
        "mov [rip + {values} + 104], r13",
        "mov [rip + {values} + 112], r14",
        "mov [rip + {values} + 120], r15",
        "mov rsp, [rip + {stack}]",
        "pushfq",
        "pop qword ptr [rip + {values} + 128]",
        // Ordinary flags again.
        "push 2",
        "popfq",
        "pop r15", "pop r14", "pop r13", "pop r12", "pop rbp", "pop rbx",
        "ret",
        values = sym VALUES,
        stack = sym STACK,
    )
}

/// Makes a system call with the given values in the registers, and checks that
/// only the specified ones change. Returns `rax`.
fn check_registers(before: [u64; REGISTERS]) -> u64 {
    let values = &raw mut VALUES;
    // SAFETY: the program has one thread, and no reference to this exists.
    unsafe { values.write(before) };
    call_with_values();
    // SAFETY: as above.
    let after = unsafe { values.read() };
    for (index, (before, after)) in before.iter().zip(&after).enumerate() {
        if ![RAX, RCX, R11].contains(&index) {
            assert_eq!(before, after, "register {index} of `VALUES`");
        }
    }
    after[RAX]
}

/// A system call changes only the registers that it may change, whatever they
/// hold.
fn registers() {
    // Carry, parity, interrupts, direction, nested task and alignment check. The
    // last three would confuse a kernel that kept them.
    let flags = 1 | 1 << 1 | 1 << 2 | 1 << 9 | 1 << 10 | 1 << 14 | 1 << 18;
    let mut values = [0; REGISTERS];
    for (index, value) in (0x1111_u64..).zip(&mut values) {
        *value = index << 40 | index;
    }
    // No call has the number 0. The stack pointer is not a valid address.
    values[RAX] = 0;
    values[7] = 1 << 63;
    values[REGISTERS - 1] = flags;
    assert_eq!(check_registers(values), Error::InvalidCall.number());

    // A successful call that the kernel must split into several runs.
    let table = own(FREE);
    let untyped = own(BootInfo::FIRST_UNTYPED);
    values[RAX] = abi::number::RETYPE;
    values[5] = untyped.raw();
    values[4] = object::CAP_TABLE;
    values[3] = 20;
    values[10] = 1;
    values[8] = table.raw();
    assert_eq!(check_registers(values), 0);
    assert_eq!(kernel::revoke(untyped), Ok(()));
}
