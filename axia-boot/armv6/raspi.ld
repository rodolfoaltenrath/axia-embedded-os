/* QEMU Raspberry Pi Zero test image only, never for the target device. */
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
        __stack_bottom = .;
        . += 0x80000;
        __stack_top = .;
    } > RAM
    /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
}
ASSERT((__bss_start & 3) == 0 && (__bss_end & 3) == 0, "BSS must be word aligned")
ASSERT((__stack_top & 15) == 0, "stack must be 16-byte aligned")
ASSERT(__stack_top <= ORIGIN(RAM) + LENGTH(RAM), "test image exceeds QEMU RAM")
/* Reserved for the graphical QEMU-only retained startup and fatal records. */
ASSERT(__stack_top <= 0x01fff000, "test image overlaps retained startup record")
