/* This test changes CP15 registers only on the private QEMU machine. */
.syntax unified
.arm
.section .text.boot,"ax"
.global _start
_start:
    ldr sp, =stack_top
    /* Distinct bases and domains make interchanged selectors detectable. */
    ldr r0, =0x4000
    mcr p15, 0, r0, c2, c0, 0
    ldr r0, =0x8000
    mcr p15, 0, r0, c2, c0, 1
    ldr r0, =0x55555555
    mcr p15, 0, r0, c3, c0, 0
    ldr r0, =0x12345678
    mcr p15, 0, r0, c13, c0, 1
    isb
    mrs r4, cpsr
    mrc p15, 0, r5, c1, c0, 0
    mrc p15, 0, r6, c2, c0, 2
    mrc p15, 0, r7, c2, c0, 0
    mrc p15, 0, r8, c2, c0, 1
    mrc p15, 0, r9, c3, c0, 0
    mrc p15, 0, r10, c13, c0, 0
    mrc p15, 0, r11, c13, c0, 1
    mov r0, #0
    bl axia_mmu_state
    /* Flags can change between calls; compare mode and interrupt masks. */
    eor r0, r0, r4
    tst r0, #0xdf
    bne failed
    mov r0, #1
    bl axia_mmu_state
    cmp r0, r5
    bne failed
    mov r0, #2
    bl axia_mmu_state
    cmp r0, r6
    bne failed
    mov r0, #3
    bl axia_mmu_state
    cmp r0, r7
    bne failed
    mov r0, #4
    bl axia_mmu_state
    cmp r0, r8
    bne failed
    mov r0, #5
    bl axia_mmu_state
    cmp r0, r9
    bne failed
    mov r0, #6
    bl axia_mmu_state
    cmp r0, r10
    bne failed
    mov r0, #7
    bl axia_mmu_state
    cmp r0, r11
    bne failed
    mov r0, #8
    bl axia_mmu_state
    cmn r0, #1
    bne failed
    ldr r1, =0x20026
    b done
failed:
    ldr r1, =0x20023
done:
    mov r0, #0x18
    svc #0x123456
1:  b 1b
.section .bss,"aw",%nobits
.align 4
.space 16384
stack_top:
