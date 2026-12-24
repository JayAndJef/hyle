/* The layout of a program: code, constants and variables, each on pages of
   its own, because the kernel gives each page one kind of access. */
OUTPUT_FORMAT(elf64-x86-64)
ENTRY(_start)

PHDRS
{
    text    PT_LOAD FLAGS(5); /* read, execute */
    rodata  PT_LOAD FLAGS(4); /* read */
    data    PT_LOAD FLAGS(6); /* read, write */
}

/* The library `alloc` comes compiled for systems that can unwind after a panic, and its
   code names this function. Our programs are built to abort instead, so nothing ever calls
   it. If something did, the program would end there, because nothing can be executed at
   address 0. */
PROVIDE(_Unwind_Resume = 0);

SECTIONS
{
    /* Tables for unwinding after a panic, which our programs never do. The last kind
       holds the address of a function for that, `rust_eh_personality`, which does not
       exist here. It must come before `.data`. Code that called the function would
       still fail to link. */
    /DISCARD/ : { *(.eh_frame*) *(.gcc_except_table*) *(.data.*DW.ref.*) }

    . = 0x400000;
    .text : { *(.text .text.*) } :text

    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) } :rodata

    . = ALIGN(4096);
    .data : { *(.data .data.*) *(.got .got.*) } :data
    .bss : { *(.bss .bss.*) *(COMMON) } :data

    /DISCARD/ : { *(.note .note.*) *(.comment*) }
}
