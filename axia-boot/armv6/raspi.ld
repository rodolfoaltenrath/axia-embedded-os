/* QEMU Raspberry Pi Zero test image only, never for the GP-430. */
ENTRY(_start)
MEMORY { RAM (rwx) : ORIGIN = 0x00008000, LENGTH = 0x01ff8000 }
SECTIONS {
    .text : ALIGN(4) { KEEP(*(.text.boot)) *(.text .text.*) } > RAM
    .rodata : ALIGN(4) { *(.rodata .rodata.*) } > RAM
    .data : ALIGN(4) { *(.data .data.*) } > RAM
    .bss (NOLOAD) : ALIGN(8) {
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    } > RAM
    .stack (NOLOAD) : ALIGN(16) {
        . += 0x80000;
        __stack_top = .;
    } > RAM
    /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
