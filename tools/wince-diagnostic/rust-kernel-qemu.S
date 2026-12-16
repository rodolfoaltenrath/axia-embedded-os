/* QEMU-only test: relocate the packed PIE and call the actual Axia kernel. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    ldr sp, =original_top
    ldr r4, =packed
    ldr r5, [r4, #12]
    add r6, r4, #16
    add r7, r6, r5, lsl #2
1:  cmp r5, #0
    beq 2f
    ldr r0, [r6], #4
    ldr r1, [r7, r0]
    add r1, r1, r7
    str r1, [r7, r0]
    subs r5, r5, #1
    b 1b
2:  ldr r2, [r4, #8]
    add r0, r7, r2
    ldr r1, =stack_top
    ldr r2, =pixels
    ldr r3, =261120
    bl axia_call_kernel_with_stack
    ldr r1, =0x41584b52
    cmp r0, r1
    bne failed
    ldr r0, =pixels
    ldr r1, =261120
    mov r2, #0
3:  ldrb r3, [r0], #1
    orr r2, r2, r3
    subs r1, r1, #1
    bne 3b
    cmp r2, #0
    beq failed
    ldr r1, =0x20026
    b done
failed:
    ldr r1, =0x20023
done:
    mov r0, #0x18
    svc #0x123456
4:  b 4b
.section .data,"aw"
.align 2
packed:
    .incbin "target/wince-diagnostic/axia-kernel-probe.axkp"
.section .bss,"aw",%nobits
.align 4
pixels: .space 261120
.align 4
.space 524288
stack_top:
.space 16384
original_top:
