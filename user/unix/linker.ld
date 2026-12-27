/* The layout of a Unix program. Each segment begins at a multiple of 4,096, as Hyle demands, and
   the first one has the header of the file, which the start of the program reads. */
OUTPUT_FORMAT(elf64-x86-64)
ENTRY(_start)

PHDRS
{
    text    PT_LOAD FILEHDR PHDRS FLAGS(5); /* read, execute */
    rodata  PT_LOAD FLAGS(4);               /* read */
    data    PT_LOAD FLAGS(6);               /* read, write */
    tls     PT_TLS FLAGS(4);
    unwind  PT_GNU_EH_FRAME FLAGS(4);
    stack   PT_GNU_STACK FLAGS(6);          /* `-z stack-size` changes its size */
}

SECTIONS
{
    PROVIDE_HIDDEN(__executable_start = 0x400000);
    . = 0x400000 + SIZEOF_HEADERS;

    .init : { KEEP(*(SORT_NONE(.init))) } :text
    .text : { *(.text.unlikely .text.*_unlikely .text.unlikely.*) *(.text .text.* .gnu.linkonce.t.*) } :text
    .fini : { KEEP(*(SORT_NONE(.fini))) } :text
    PROVIDE(etext = .);

    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.* .gnu.linkonce.r.*) } :rodata
    .eh_frame_hdr : { *(.eh_frame_hdr) *(.eh_frame_entry .eh_frame_entry.*) } :rodata :unwind
    .eh_frame : ONLY_IF_RO { KEEP(*(.eh_frame)) *(.eh_frame.*) } :rodata
    .gcc_except_table : ONLY_IF_RO { *(.gcc_except_table .gcc_except_table.*) } :rodata

    . = ALIGN(4096);
    .tdata : { PROVIDE_HIDDEN(__tdata_start = .); *(.tdata .tdata.* .gnu.linkonce.td.*) } :data :tls
    .tbss : { *(.tbss .tbss.* .gnu.linkonce.tb.*) *(.tcommon) } :data :tls
    .preinit_array : {
        PROVIDE_HIDDEN(__preinit_array_start = .);
        KEEP(*(.preinit_array))
        PROVIDE_HIDDEN(__preinit_array_end = .);
    } :data
    .init_array : {
        PROVIDE_HIDDEN(__init_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*) SORT_BY_INIT_PRIORITY(.ctors.*)))
        KEEP(*(.init_array .ctors))
        PROVIDE_HIDDEN(__init_array_end = .);
    } :data
    .fini_array : {
        PROVIDE_HIDDEN(__fini_array_start = .);
        KEEP(*(SORT_BY_INIT_PRIORITY(.fini_array.*) SORT_BY_INIT_PRIORITY(.dtors.*)))
        KEEP(*(.fini_array .dtors))
        PROVIDE_HIDDEN(__fini_array_end = .);
    } :data
    .data.rel.ro : { *(.data.rel.ro.local* .gnu.linkonce.d.rel.ro.local.*) *(.data.rel.ro .data.rel.ro.*) } :data
    .got : { *(.got) *(.igot) *(.got.plt) *(.igot.plt) } :data
    .data : { *(.data .data.* .gnu.linkonce.d.*) } :data
    PROVIDE(edata = .); _edata = .;
    __bss_start = .;
    .bss : { *(.bss .bss.* .gnu.linkonce.b.*) *(COMMON) } :data
    . = ALIGN(8);
    _end = .; PROVIDE(end = .);

    /DISCARD/ : { *(.note .note.*) *(.gnu.lto_*) }
}
