/* QEMU virt experiment only: branch to the loaded kernel and never return. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    cpsid if
    ldr sp, =loader_stack_top
    ldr r0, =packed
    ldr r1, =packed_end - packed
    ldr r2, =image
    ldr r3, =1048576
    bl axia_qemu_load_image
    cmp r0, #0
    beq failed
    mov r4, r0

    ldr r0, =context
    ldr r1, =pixels
    str r1, [r0, #0]
    ldr r1, =reference
    str r1, [r0, #4]
    ldr r1, =payload_stack_bottom
    str r1, [r0, #8]
    ldr r2, =0x19a25c67
    str r2, [r1]
    ldr r1, =payload_stack_top
    str r1, [r0, #12]
    mov sp, r1
    /* This bench starts with translation and caches disabled. It does not
       attempt to take over a running OS or change those settings. */
    dsb sy
    isb sy
#ifdef AXIA_HANDOFF_IRQ_UNMASKED
    cpsie i
#endif
    ldr lr, =failed
    bx r4
failed:
    ldr r1, =0x20023
    mov r0, #0x18
    svc #0x123456
1:  b 1b
.section .rodata,"a"
.align 2
packed:
    .incbin "target/wince-diagnostic/axia-handoff-probe.axkp"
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
context: .space 16
image: .space 1048576
pixels: .space 261120
.align 4
payload_stack_bottom: .space 524288
payload_stack_top:
.space 16384
loader_stack_top:
