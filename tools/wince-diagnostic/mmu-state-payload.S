.syntax unified
.arm
.text
.align 2
.global axia_mmu_state
axia_mmu_state:
#ifdef AXIA_QEMU_CORRUPT_SELECTOR
    /* Negative test only: TTBR1 request accidentally reads TTBR0 instead. */
    cmp r0, #4
    moveq r0, #3
#endif
    .incbin "rust-mmu-state.bin"
