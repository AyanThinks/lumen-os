/* Lumen kernel: linked in the top 2 GiB. Each output section is page-aligned so
   the kernel can map .text RX, .rodata R+NX, .data/.bss RW+NX (W^X). */
ENTRY(_start)

SECTIONS
{
    . = 0xFFFFFFFF80000000;
    __kernel_start = .;

    .text : ALIGN(4K) {
        __text_start = .;
        *(.text.entry)
        *(.text .text.*)
        . = ALIGN(4K);
        __text_end = .;
    }

    .rodata : ALIGN(4K) {
        __rodata_start = .;
        *(.rodata .rodata.*)
        *(.eh_frame_hdr) *(.eh_frame)
        . = ALIGN(4K);
        __rodata_end = .;
    }

    .data : ALIGN(4K) {
        __data_start = .;
        *(.data .data.*)
        *(.got .got.*)
    }

    .bss : ALIGN(16) {
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4K);
        __data_end = .;
    }

    __kernel_end = .;

    /DISCARD/ : { *(.comment) *(.note .note.*) }
}
