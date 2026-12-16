/* QEMU-only validation of an extracted renderer payload at a nonzero address. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    ldr sp, =stack_top
    ldr r0, =pixels
    ldr r1, =261120
    bl payload
    ldr r1, =0x41584652
    cmp r0, r1
    bne failed
    ldr r0, =pixels
    ldrh r1, [r0]
    ldr r2, =0xf800
    cmp r1, r2
    bne failed
    ldrh r1, [r0, #240]
    ldr r2, =0x07e0
    cmp r1, r2
    bne failed
    add r0, r0, #240
    ldrh r1, [r0, #240]
    cmp r1, #31
    bne failed
    add r0, r0, #240
    ldrh r1, [r0, #240]
    ldr r2, =0xffff
    cmp r1, r2
    bne failed
    ldr r1, =success_reason
    b done
failed:
    ldr r1, =failure_reason
done:
    mov r0, #0x18
    ldr r1, [r1]
    svc #0x123456
1:  b 1b
.align 2
payload:
    .incbin "target/wince-diagnostic/rust-render-probe.bin"
success_reason: .word 0x20026
failure_reason: .word 0x20023
.section .bss,"aw",%nobits
.align 4
pixels: .space 261120
.align 4
.space 16384
stack_top:
