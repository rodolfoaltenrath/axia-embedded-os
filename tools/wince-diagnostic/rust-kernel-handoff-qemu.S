/* QEMU virt experiment only: branch to the loaded kernel and never return. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    cpsid if
    ldr sp, =loader_stack_top
#ifdef AXIA_HANDOFF_MMU
    bl setup_qemu_mmu
#endif
    ldr r0, =packed
    ldr r1, =packed_end - packed
    ldr r2, =image
#ifdef AXIA_HANDOFF_FRAGMENTED
    ldr r2, =0x80000000
#elif defined(AXIA_HANDOFF_MMU)
    add r2, r2, #0x40000000  /* Non-identity virtual alias of image. */
#endif
    ldr r3, =1048576
    bl axia_qemu_load_image
    cmp r0, #0
    beq failed
    mov r4, r0
#ifdef AXIA_HANDOFF_MMU
    bl sync_qemu_image
#endif

    ldr r0, =context
#ifdef AXIA_HANDOFF_READONLY_FRAME
    ldr r1, =0x80000000       /* Page will be made read-only below. */
#else
    ldr r1, =pixels
#ifdef AXIA_HANDOFF_NONIDENTITY_FRAME
    add r1, r1, #0x40000000   /* Valid alias, but declared as identity below. */
#endif
#endif
    str r1, [r0, #0]
    ldr r1, =reference
    str r1, [r0, #4]
#ifdef AXIA_HANDOFF_BAD_PLAN
    ldr r1, =pixels             /* Stack conflicts with the framebuffer. */
#else
    ldr r1, =payload_stack_bottom
#endif
    str r1, [r0, #8]
    ldr r2, =0x19a25c67
    str r2, [r1]
    ldr r1, =payload_stack_top
    str r1, [r0, #12]
    mov r2, #0
#if defined(AXIA_HANDOFF_MMU) && !defined(AXIA_HANDOFF_WRONG_STATE)
    ldr r2, =0x1005
#endif
    str r2, [r0, #16]
    ldr r2, =image
#if defined(AXIA_HANDOFF_FRAGMENTED) && !defined(AXIA_HANDOFF_WRONG_ADDRESS)
    ldr r2, =0x80000000
#elif defined(AXIA_HANDOFF_MMU) && !defined(AXIA_HANDOFF_WRONG_ADDRESS)
    add r2, r2, #0x40000000
#endif
    str r2, [r0, #20]
    add r2, r2, #0x100000
    str r2, [r0, #24]

    /* Declare both the virtual mapping and the physical backing. QEMU owns
       these ranges; a real platform must establish that separately. */
    ldr r2, =image
#ifdef AXIA_HANDOFF_FRAGMENTED
    ldr r2, =0x80000000
#elif defined(AXIA_HANDOFF_MMU)
    add r2, r2, #0x40000000
#endif
    str r2, [r0, #28]
    ldr r2, =image
    str r2, [r0, #32]
    ldr r2, =packed
    ldr r2, [r2, #4]
    str r2, [r0, #36]
    ldr r2, =_start
    str r2, [r0, #40]
    ldr r3, =__bss_start
    sub r3, r3, r2
    str r3, [r0, #44]
    ldr r2, =payload_stack_top
    str r2, [r0, #48]
    ldr r2, =16384
    str r2, [r0, #52]
#ifdef AXIA_HANDOFF_MMU
    ldr r2, =page_table
    str r2, [r0, #56]
    ldr r2, =(page_tables_end - page_table)
    str r2, [r0, #60]
#else
    mov r2, #0
    str r2, [r0, #56]
    str r2, [r0, #60]
#endif
#ifdef AXIA_HANDOFF_FRAGMENTED
    ldr r2, =physical_spans
#ifdef AXIA_HANDOFF_BAD_FRAGMENT
    ldr r3, [r2]
    str r3, [r2, #8]           /* Duplicate one declared physical page. */
#endif
#ifdef AXIA_HANDOFF_WRONG_MAPPING
    ldr r3, [r2]
    ldr r5, [r2, #8]
    str r5, [r2]
    str r3, [r2, #8]           /* Distinct pages, but declared out of order. */
#endif
    str r2, [r0, #64]
    mov r2, #256
    str r2, [r0, #68]
#else
    mov r2, #0
    str r2, [r0, #64]
    str r2, [r0, #68]
#endif
#ifdef AXIA_HANDOFF_XN_IMAGE
    ldr r2, =second_level
    ldr r3, [r2]
    orr r3, r3, #1             /* First image page marked execute-never. */
    str r3, [r2]
    dsb sy
#endif
#ifdef AXIA_HANDOFF_READONLY_FRAME
    ldr r2, =second_level
    ldr r3, [r2]
    bic r3, r3, #0x30
    orr r3, r3, #0x10
    orr r3, r3, #0x200        /* AP=101: privileged read-only. */
    str r3, [r2]
    dsb sy
    mov r3, #0
    mcr p15, 0, r3, c8, c7, 0
    dsb sy
    isb sy
    ldr r2, =0x80000000
    mcr p15, 0, r2, c7, c8, 1 /* ATS1CPW: PL1 write translation. */
    isb sy
    mrc p15, 0, r3, c7, c4, 0 /* PAR: bit 0 indicates a fault. */
    tst r3, #1
    beq failed
    ldr r1, =write_fault_message
    mov r0, #4
    svc #0x123456
    ldr r0, =context
#endif
#ifdef AXIA_HANDOFF_MANAGER_DOMAIN
    mov r2, #3                 /* Manager ignores descriptor permissions. */
    mcr p15, 0, r2, c3, c0, 0
    isb sy
#endif
    mov r1, r4
    bl axia_qemu_validate_handoff
    cmp r0, #3
    beq bad_permissions
    cmp r0, #2
    beq bad_mapping
    cmp r0, #1
    bne bad_plan
    ldr r0, =context
    ldr r1, [r0, #12]
    mov sp, r1
    /* No running OS exists on this QEMU-only test image. */
    dsb sy
    isb sy
#ifdef AXIA_HANDOFF_IRQ_UNMASKED
    cpsie i
#endif
    ldr lr, =failed
    bx r4

bad_plan:
    ldr r1, =bad_plan_message
    mov r0, #4
    svc #0x123456
    b failed

bad_mapping:
    ldr r1, =bad_mapping_message
    mov r0, #4
    svc #0x123456
    b failed

bad_permissions:
    ldr r1, =bad_permissions_message
    mov r0, #4
    svc #0x123456
    b failed

#ifdef AXIA_HANDOFF_MMU
/* QEMU virt RAM is 0x40000000..0x47ffffff. Create 1 MiB sections with
   identity and 0x80000000 aliases. Never use these mappings on hardware. */
setup_qemu_mmu:
    ldr r0, =page_table
    mov r1, #0
    mov r2, #4096
2:  str r1, [r0], #4
    subs r2, r2, #1
    bne 2b
    ldr r0, =page_table
    ldr r1, =0x40000000
    ldr r2, =0x48000000
    ldr r3, =0x1c0e  /* section, full access, normal WB/WA */
3:  orr r5, r1, r3
    str r5, [r0, r1, lsr #18]
    add r6, r1, #0x40000000
    str r5, [r0, r6, lsr #18]
    add r1, r1, #0x100000
    cmp r1, r2
    blo 3b
#ifdef AXIA_HANDOFF_FRAGMENTED
    /* Map virtual 0x80000000 through 256 reordered 4 KiB physical pages. */
    ldr r8, =second_level
    ldr r9, =image
    ldr r10, =physical_spans
    mov r7, #0
5:  eor r5, r7, #1
    add r5, r9, r5, lsl #12
    str r5, [r10], #4
    mov r11, #4096
    str r11, [r10], #4
    orr r5, r5, #0x7e           /* Small page, full access, normal WB/WA. */
    str r5, [r8, r7, lsl #2]
    add r7, r7, #1
    cmp r7, #256
    blo 5b
    ldr r5, =second_level
    orr r5, r5, #1             /* Coarse second-level table. */
    ldr r6, =0x80000000
    str r5, [r0, r6, lsr #18]
#endif
#ifdef AXIA_HANDOFF_INTERACTIVE
    /* QEMU virt PL011: 1 MiB strongly ordered device section. */
    ldr r1, =0x09000000
    ldr r2, =0x09000c02
    str r2, [r0, r1, lsr #18]
#endif
#ifdef AXIA_HANDOFF_SPLIT
    /* A separate TTBR1 table makes upper-half translation observable. */
    ldr r5, =page_table_high
    mov r6, r0
    mov r7, #4096
6:  ldr r8, [r6], #4
    str r8, [r5], #4
    subs r7, r7, #1
    bne 6b
#endif
    mov r1, #0
    dsb sy
#ifdef AXIA_HANDOFF_SPLIT
    mov r1, #1                  /* N=1: low half TTBR0, high half TTBR1. */
#endif
    mcr p15, 0, r1, c2, c0, 2  /* TTBCR: short descriptors */
    mcr p15, 0, r0, c2, c0, 0
#ifdef AXIA_HANDOFF_SPLIT
    ldr r2, =page_table_high
    mcr p15, 0, r2, c2, c0, 1
#endif
    mov r1, #0
    mov r2, #1                   /* Domain 0 client */
    mcr p15, 0, r2, c3, c0, 0
    mcr p15, 0, r1, c8, c7, 0  /* Invalidate unified TLB */
    mcr p15, 0, r1, c7, c5, 0  /* Invalidate instruction cache */
    mcr p15, 0, r1, c7, c5, 6  /* Invalidate branch predictor */
    dsb sy
    isb sy
    mrc p15, 0, r2, c1, c0, 0
    bic r2, r2, #(1 << 28)      /* Disable TEX remapping. */
    bic r2, r2, #(1 << 29)      /* Use full AP permissions. */
    orr r2, r2, #0x1000
    orr r2, r2, #5              /* I-cache, D-cache, MMU */
    mcr p15, 0, r2, c1, c0, 0
    isb sy
    bx lr

/* Clean written data to PoU using CTR.DminLine, then invalidate I-cache.
   Only this single-core QEMU bench's cache/mapping assumptions apply. */
sync_qemu_image:
#ifdef AXIA_HANDOFF_FRAGMENTED
    ldr r0, =0x80000000
#else
    ldr r0, =image
    add r0, r0, #0x40000000
#endif
    ldr r1, =packed
    ldr r1, [r1, #4]
    add r1, r0, r1
    mrc p15, 0, r2, c0, c0, 1
    ubfx r2, r2, #16, #4
    mov r3, #4
    lsl r3, r3, r2
    sub r2, r3, #1
    bic r0, r0, r2
4:  mcr p15, 0, r0, c7, c11, 1 /* DCCMVAU */
    add r0, r0, r3
    cmp r0, r1
    blo 4b
    dsb sy
    mov r0, #0
    mcr p15, 0, r0, c7, c5, 0
    mcr p15, 0, r0, c7, c5, 6
    dsb sy
    isb sy
    bx lr
#endif
failed:
    ldr r1, =0x20023
    mov r0, #0x18
    svc #0x123456
1:  b 1b
.section .rodata,"a"
.align 2
bad_plan_message: .asciz "AXIA: handoff layout rejected\n"
bad_mapping_message: .asciz "AXIA: handoff mapping rejected\n"
bad_permissions_message: .asciz "AXIA: handoff permissions rejected\n"
write_fault_message: .asciz "AXIA: QEMU write translation fault confirmed\n"
.align 2
packed:
#ifdef AXIA_HANDOFF_INTERACTIVE
    .incbin "target/wince-diagnostic/axia-interactive-probe.axkp"
#else
    .incbin "target/wince-diagnostic/axia-handoff-probe.axkp"
#endif
packed_end:
.align 2
reference:
    .incbin "target/wince-diagnostic/kernel-reference.rgb565"
reference_end:
.if (reference_end - reference) != 261120
    .error "invalid RGB565 reference length"
.endif
.section .bss,"aw",%nobits
.align 4
context: .space 72
#ifdef AXIA_HANDOFF_FRAGMENTED
.align 12
#endif
image: .space 1048576
pixels: .space 261120
.align 4
payload_stack_bottom: .space 524288
payload_stack_top:
.space 16384
loader_stack_top:
#ifdef AXIA_HANDOFF_MMU
.align 14
page_table: .space 16384
#ifdef AXIA_HANDOFF_FRAGMENTED
.align 10
second_level: .space 1024
physical_spans: .space 2048
physical_spans_end:
#endif
#ifdef AXIA_HANDOFF_SPLIT
.align 14
page_table_high: .space 16384
#endif
page_tables_end:
#endif
