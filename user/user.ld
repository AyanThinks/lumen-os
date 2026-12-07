/* Static Lumen user executables at 4 MiB. Text R+X, rodata R, data/bss RW: separate pages (W^X). */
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
