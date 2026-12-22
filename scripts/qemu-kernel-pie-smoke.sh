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
reference=$work/target/wince-diagnostic/kernel-reference.rgb565
if [[ -n ${AXIA_KERNEL_REFERENCE:-} ]]; then
    cp -- "$AXIA_KERNEL_REFERENCE" "$reference"
else
    cargo run --locked --release -p axia-kernel --example probe-frame -- "$reference"
fi
ld.lld -m armelf -pie --no-dynamic-linker -e axia_kernel_probe --gc-sections \
    "$library" -o "$work/kernel.elf"
AXIA_TEST_ELF="$work/kernel.elf" python3 -m unittest discover -s tools/wince-diagnostic -p test_pack_kernel_probe.py
python3 tools/wince-diagnostic/pack-kernel-probe.py "$work/kernel.elf" \
    "$work/target/wince-diagnostic/axia-kernel-probe.axkp"
(
    cd "$work"
    clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/privileged-stack-trampoline.S" -o trampoline.o
    build_test() {
        clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/rust-kernel-qemu.S" -o probe.o
        ld.lld -m armelf -T "$root/axia-boot/virt/virt.ld" -e _start probe.o trampoline.o "$library" -o test.elf
    }
    run_test() {
        timeout 60s qemu-system-arm -M virt -cpu cortex-a7 -m 128M -smp 1 -nic none \
            -nographic -semihosting-config enable=on,target=native -kernel test.elf
    }
    build_test
    run_test
    # Prove the comparison really rejects a one-byte difference.
    python3 -c 'from pathlib import Path; p = Path("target/wince-diagnostic/kernel-reference.rgb565"); b = bytearray(p.read_bytes()); b[0] ^= 1; p.write_bytes(b)'
    build_test
    status=0
    run_test || status=$?
    if [[ $status -ne 1 ]]; then
        echo "corrupted reference returned unexpected QEMU status $status" >&2
        exit 1
    fi
)
echo 'PIE relocation and host framebuffer comparison passed on QEMU Cortex-A7'
