/* QEMU-only: load the same packed kernel at two addresses and compare frames. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    ldr sp, =original_top
#if AXIA_ALIGNED_FORMAT
    /* AXK2 declares 16-byte alignment. Rejection must precede all writes. */
    ldr r2, =image1
    add r2, r2, #4
    ldr r1, =0x5aa55aa5
    str r1, [r2]
    ldr r0, =packed
    ldr r1, =packed_end - packed
    ldr r3, =1048576 - 4
    bl axia_qemu_load_image
    cmp r0, #0
    bne failed
    ldr r2, =image1
    ldr r2, [r2, #4]
    ldr r1, =0x5aa55aa5
    cmp r2, r1
    bne failed
#endif
    /* Corrupt the last relocation after a valid first one. The Rust loader
       must reject it before it writes anything to the destination. */
    ldr r4, =packed
    ldr r5, =bad_packed
    ldr r6, =packed_end - packed
5:  ldrb r7, [r4], #1
    strb r7, [r5], #1
    subs r6, r6, #1
    bne 5b
    ldr r4, =bad_packed
    ldr r5, [r4, #12]
    cmp r5, #2
    blo failed
#if AXIA_ALIGNED_FORMAT
    add r6, r4, #20
#else
    add r6, r4, #16
#endif
    ldr r7, [r6]
    add r6, r6, r5, lsl #2
    str r7, [r6, #-4]
    ldr r1, =0x5aa55aa5
    ldr r2, =image1
    str r1, [r2]
    mov r0, r4
    ldr r1, =packed_end - packed
    ldr r3, =1048576
    bl axia_qemu_load_image
    cmp r0, #0
    bne failed
    ldr r0, =image1
    ldr r0, [r0]
    ldr r1, =0x5aa55aa5
    cmp r0, r1
    bne failed

    ldr r0, =packed
    ldr r1, =packed_end - packed
    ldr r2, =image1
    ldr r3, =1048576
    bl axia_qemu_load_image
    cmp r0, #0
    beq failed
    ldr r1, =entry1
    str r0, [r1]
    ldr r0, =packed
    ldr r1, =packed_end - packed
    ldr r2, =image2
    ldr r3, =1048576
    bl axia_qemu_load_image
    cmp r0, #0
    beq failed
    ldr r1, =entry2
    str r0, [r1]

    ldr r0, =0x5aa55aa5
    ldr r1, =guard1_before
    str r0, [r1]
    ldr r1, =guard1_after
    str r0, [r1]
    ldr r1, =guard2_before
    str r0, [r1]
    ldr r1, =guard2_after
    str r0, [r1]

    ldr r0, =entry1
    ldr r0, [r0]
    ldr r2, =pixels1
    bl run_image
    ldr r0, =entry2
    ldr r0, [r0]
    ldr r2, =pixels2
    bl run_image

    ldr r0, =guard1_before
    bl check_guard
    ldr r0, =guard1_after
    bl check_guard
    ldr r0, =guard2_before
    bl check_guard
    ldr r0, =guard2_after
    bl check_guard

    ldr r0, =pixels1
    ldr r1, =pixels2
    ldr r2, =261120
    ldr r6, =reference_pixels
    mov r3, #0
1:  ldrb r4, [r0], #1
    ldrb r5, [r1], #1
    cmp r4, r5
    bne failed
    ldrb r5, [r6], #1
    cmp r4, r5
    bne failed
    orr r3, r3, r4
    subs r2, r2, #1
    bne 1b
    cmp r3, #0
    beq failed
    ldr r1, =0x20026
    b done

run_image:
    push {r4, lr}
    ldr r1, =stack_top
    ldr r3, =261120
    bl axia_call_kernel_with_stack
    ldr r1, =0x41584b52
    cmp r0, r1
    bne failed
    pop {r4, pc}

check_guard:
    ldr r0, [r0]
    ldr r1, =0x5aa55aa5
    cmp r0, r1
    bne failed
    bx lr
failed:
    ldr r1, =0x20023
done:
    mov r0, #0x18
    svc #0x123456
4:  b 4b
.section .rodata,"a"
.align 2
packed:
    .incbin "target/wince-diagnostic/axia-kernel-probe.axkp"
packed_end:
.align 2
reference_pixels:
    .incbin "target/wince-diagnostic/kernel-reference.rgb565"
reference_end:
.if (reference_end - reference_pixels) != 261120
    .error "invalid RGB565 reference length"
.endif
.section .bss,"aw",%nobits
.align 4
entry1: .space 4
entry2: .space 4
bad_packed: .space 1048852 /* 1 MiB + AXK2 header + 64 relocations */
.align 4
image1: .space 1048576
.align 4
image2: .space 1048576
guard1_before: .space 4
pixels1: .space 261120
guard1_after: .space 4
guard2_before: .space 4
pixels2: .space 261120
guard2_after: .space 4
.align 4
.space 524288
stack_top:
.space 16384
original_top:
