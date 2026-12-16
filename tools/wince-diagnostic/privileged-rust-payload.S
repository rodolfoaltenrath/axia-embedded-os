/* Bytes extracted from rust-return-probe.o; linked into the DLL's code. */
.syntax unified
.arm
.text
.align 2
.global axia_rust_privileged
axia_rust_privileged:
    .incbin "rust-return-probe.bin"
.align 2
.global axia_rust_state
axia_rust_state:
    .incbin "rust-privileged-state.bin"
.align 2
.global axia_rust_stack_pointer
axia_rust_stack_pointer:
    .incbin "rust-stack-probe.bin"
