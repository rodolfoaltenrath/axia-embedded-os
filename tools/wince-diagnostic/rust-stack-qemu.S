.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    ldr sp, =original_top
    mov r5, sp
    ldr r0, =payload
    ldr r1, =temporary_top
    mov r2, #0
    bl axia_call_with_stack
    ldr r1, =temporary_bottom
    cmp r0, r1
    bls failed
    ldr r1, =temporary_top
    cmp r0, r1
    bhi failed
    cmp r5, sp
    bne failed
    ldr r1, =0x20026
    b done
failed:
    ldr r1, =0x20023
done:
    mov r0, #0x18
    svc #0x123456
1:  b 1b
.align 2
payload:
    .incbin "target/wince-diagnostic/rust-stack-probe.bin"
.section .bss,"aw",%nobits
.align 4
temporary_bottom: .space 4096
temporary_top:
.space 16384
original_top:
