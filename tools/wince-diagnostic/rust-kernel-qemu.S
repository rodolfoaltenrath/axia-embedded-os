/* QEMU-only: load the same packed kernel at two addresses and compare frames. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    ldr sp, =original_top
    ldr r0, =image1
    bl load_image
    ldr r0, =image2
    bl load_image

    ldr r0, =0x5aa55aa5
    ldr r1, =guard1_before
    str r0, [r1]
    ldr r1, =guard1_after
    str r0, [r1]
    ldr r1, =guard2_before
    str r0, [r1]
    ldr r1, =guard2_after
    str r0, [r1]

    ldr r0, =image1
    ldr r2, =pixels1
    bl run_image
    ldr r0, =image2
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
    mov r3, #0
1:  ldrb r4, [r0], #1
    ldrb r5, [r1], #1
    cmp r4, r5
    bne failed
    orr r3, r3, r4
    subs r2, r2, #1
    bne 1b
    cmp r3, #0
    beq failed
    ldr r1, =0x20026
    b done

/* Copy from the immutable packed image and apply relative relocations. */
load_image:
    ldr r1, =packed
    ldr r2, [r1, #12]
    add r3, r1, #16
    add r4, r3, r2, lsl #2
    ldr r5, [r1, #4]
    mov r6, #0
2:  cmp r6, r5
    beq 3f
    ldrb r7, [r4, r6]
    strb r7, [r0, r6]
    add r6, r6, #1
    b 2b
3:  cmp r2, #0
    bxeq lr
    ldr r4, [r3], #4
    ldr r5, [r0, r4]
    add r5, r5, r0
    str r5, [r0, r4]
    subs r2, r2, #1
    b 3b

run_image:
    push {r4, lr}
    ldr r4, =packed
    ldr r4, [r4, #8]
    add r0, r0, r4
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
.section .bss,"aw",%nobits
.align 4
image1: .space 1048576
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
