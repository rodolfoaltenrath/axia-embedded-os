#!/usr/bin/env bash
# Exercise the experimental CE probe image on QEMU, not on the device.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
if [[ -n ${AXIA_KERNEL_PROBE_LIB:-} ]]; then
    library=$AXIA_KERNEL_PROBE_LIB
else
    RUSTFLAGS='-C relocation-model=pic' cargo build --locked --release \
        --manifest-path tools/wince-diagnostic/rust-kernel-probe/Cargo.toml \
        --target armv7a-none-eabi
    library=$root/tools/wince-diagnostic/rust-kernel-probe/target/armv7a-none-eabi/release/libaxia_wince_kernel_probe.a
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/target/wince-diagnostic"
ld.lld -m armelf -pie --no-dynamic-linker -e axia_kernel_probe --gc-sections \
    "$library" -o "$work/kernel.elf"
AXIA_TEST_ELF="$work/kernel.elf" python3 -m unittest discover -s tools/wince-diagnostic -p test_pack_kernel_probe.py
python3 tools/wince-diagnostic/pack-kernel-probe.py "$work/kernel.elf" \
    "$work/target/wince-diagnostic/axia-kernel-probe.axkp"
(
    cd "$work"
    clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/rust-kernel-qemu.S" -o probe.o
    clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/privileged-stack-trampoline.S" -o trampoline.o
    ld.lld -m armelf -T "$root/axia-boot/virt/virt.ld" -e _start probe.o trampoline.o "$library" -o test.elf
    timeout 60s qemu-system-arm -M virt -cpu cortex-a7 -m 128M -smp 1 -nic none \
        -nographic -semihosting-config enable=on,target=native -kernel test.elf
)
echo 'PIE relocation and framebuffer comparison passed on QEMU Cortex-A7'
