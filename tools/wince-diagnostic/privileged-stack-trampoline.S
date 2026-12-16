/* AAPCS: save caller's SP in a callee-saved register and restore on return.
 * r0=function, r1=aligned temporary stack top, r2=argument. */
.syntax unified
.arch armv5te
.arm
.text
.align 2
.global axia_call_with_stack
axia_call_with_stack:
    push {r4, lr}
    mov r4, sp
    mov r3, r0
    mov sp, r1
    mov r0, r2
    mov lr, pc
    bx r3
    mov sp, r4
    pop {r4, pc}
.align 2
.global axia_call_kernel_with_stack
/* r0=function, r1=stack top, r2=frame, r3=frame bytes. */
axia_call_kernel_with_stack:
    push {r4, lr}
    mov r4, sp
    mov r12, r0
    mov sp, r1
    mov r0, r2
    mov r1, r3
    mov lr, pc
    bx r12
    mov sp, r4
    pop {r4, pc}
