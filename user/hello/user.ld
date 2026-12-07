/* Static user executable at 4 MiB. Text is R+X, rodata R, data RW: separate pages (W^X). */
ENTRY(_start)
SECTIONS
{
    . = 0x400000;
    .text : ALIGN(4K) { *(.text.entry) *(.text .text.*) }
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) *(.eh_frame*) }
    .data : ALIGN(4K) { *(.data .data.*) *(.got*) }
    .bss : ALIGN(4K) { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.comment) *(.note .note.*) }
}
