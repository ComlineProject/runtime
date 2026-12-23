/* Arm's MPS2 boards (an385: Cortex-M3, an386: Cortex-M4). QEMU loads each segment where it
 * runs, and memory starts zeroed, so nothing is copied or cleared at reset. */

ENTRY(start)

MEMORY {
    CODE : ORIGIN = 0x00000000, LENGTH = 4M
    RAM : ORIGIN = 0x20000000, LENGTH = 4M
}

SECTIONS {
    .text : { KEEP(*(.first)) *(.text .text.*) } > CODE
    .rodata : { *(.rodata .rodata.* .srodata .srodata.*) } > CODE
    .data : { *(.data .data.* .sdata .sdata.*) } > RAM
    .bss (NOLOAD) : { *(.bss .bss.* .sbss .sbss.* COMMON) } > RAM

    heap_start = ALIGN(16);
    stack_top = ORIGIN(RAM) + LENGTH(RAM);
    heap_end = stack_top - 512K;
    ASSERT(heap_start < heap_end, "no room for a heap")

    /DISCARD/ : { *(.ARM.exidx .ARM.exidx.* .ARM.extab.* .eh_frame) }
}
