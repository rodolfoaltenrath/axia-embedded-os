/* QEMU virt, 128 MiB RAM at 0x40000000. Not for the GP-430. */
ENTRY(_start)
MEMORY { RAM (rwx) : ORIGIN = 0x40010000, LENGTH = 0x07ff0000 }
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
        __stack_bottom = .;
        . += 0x80000;
        __stack_top = .;
    } > RAM
    /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
