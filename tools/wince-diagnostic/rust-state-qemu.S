/* QEMU-only execution of the Rust privileged register reader. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    ldr sp, =stack_top
    mov r0, #0
    bl payload
    and r0, r0, #31
    cmp r0, #16
    beq failed
    mov r4, #1
1:  mov r0, r4
    bl payload
    add r4, r4, #1
    cmp r4, #5
    blo 1b
    ldr r1, =0x20026
    b done
failed:
    ldr r1, =0x20023
done:
    mov r0, #0x18
    svc #0x123456
2:  b 2b
.align 2
payload:
    .incbin "target/wince-diagnostic/rust-privileged-state.bin"
.section .bss,"aw",%nobits
.align 4
.space 16384
stack_top:
