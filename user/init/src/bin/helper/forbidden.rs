//! Things that end a program, or would on another processor.

use core::arch::asm;
use core::hint::black_box;

/// Reads a byte. It never comes back if the address is forbidden.
pub fn read(address: u64) {
    // SAFETY: it changes nothing. If this program may not read there, it ends.
    unsafe { asm!("mov al, [{}]", in(reg) address, out("al") _, options(nostack, readonly)) };
}

/// Writes a byte. It never comes back if the address is forbidden.
pub fn write(address: u64) {
    // SAFETY: `init` names only addresses where this program may not write. So it ends here.
    unsafe { asm!("mov byte ptr [{}], 1", in(reg) address, options(nostack)) };
}

/// Jumps to an address.
pub fn jump(address: u64) {
    // SAFETY: `init` names only addresses where nothing can be executed. So the program ends.
    unsafe { asm!("jmp {}", in(reg) address, options(noreturn)) };
}

/// Calls itself until the stack is full.
pub fn overflow_stack() {
    black_box(deeper(0));
}

/// Uses some more of the stack.
#[expect(
    unconditional_recursion,
    reason = "the empty Page below the stack ends the program"
)]
fn deeper(depth: u64) -> u64 {
    let used = black_box([depth; 64]);
    deeper(depth + 1) + used.iter().sum::<u64>()
}

/// Puts ones into a register of AVX-512, calls the kernel, and looks whether they are still
/// there. In a program without AVX-512, the first instruction is fault 6.
pub fn use_avx512() {
    let mut zeros: u32;
    // SAFETY: it changes no memory, and no register but these. `yield` has no arguments.
    unsafe {
        asm!(
            "vpternlogd zmm0, zmm0, zmm0, 0xff",
            "mov eax, {yield_now}",
            "syscall",
            // A bit of `k1` for each part of 32 bits that is 0.
            "vptestnmd k1, zmm0, zmm0",
            "kmovw eax, k1",
            yield_now = const abi::number::YIELD,
            out("eax") zeros,
            out("rcx") _,
            out("r11") _,
            out("xmm0") _,
            out("k1") _,
            options(nostack),
        );
    };
    assert_eq!(zeros, 0, "a register has lost its contents");

    let saved: u32;
    // SAFETY: it only reads which registers the kernel saves. The instruction exists, because
    // the one above has worked.
    unsafe {
        asm!(
            "xgetbv",
            in("ecx") 0,
            out("eax") saved,
            out("edx") _,
            options(nostack, nomem),
        );
    };
    assert_eq!(saved, 0xe7);
}
