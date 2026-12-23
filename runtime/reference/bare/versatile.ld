/* Arm's Versatile board, for cores with the classic exception vectors. QEMU loads each segment where it
 * runs, and memory starts zeroed, so nothing is copied or cleared at reset. */

ENTRY(start)

MEMORY {
    RAM : ORIGIN = 0x00000000, LENGTH = 16M
}

SECTIONS {
    .text : { KEEP(*(.first)) *(.text .text.*) } > RAM
    .rodata : { *(.rodata .rodata.* .srodata .srodata.*) } > RAM
    .data : { *(.data .data.* .sdata .sdata.*) } > RAM
    .bss (NOLOAD) : { *(.bss .bss.* .sbss .sbss.* COMMON) } > RAM

    heap_start = ALIGN(16);
    stack_top = ORIGIN(RAM) + LENGTH(RAM);
    heap_end = stack_top - 512K;
    ASSERT(heap_start < heap_end, "no room for a heap")

    /DISCARD/ : { *(.ARM.exidx .ARM.exidx.* .ARM.extab.* .eh_frame) }
}
