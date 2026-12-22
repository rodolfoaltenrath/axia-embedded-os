#!/usr/bin/env bash
# Test the exact extracted register-reader bytes on emulated Cortex-A7.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [[ -n ${AXIA_MMU_OBJECT:-} ]]; then
    cp -- "$AXIA_MMU_OBJECT" "$work/state.o"
else
    rustc --edition 2021 --target armv7a-none-eabi --crate-type lib --emit obj \
        -C opt-level=s -C relocation-model=pic "$root/tools/wince-diagnostic/rust-mmu-state.rs" -o "$work/state.o"
fi
# Only the code section is embedded. Relocations to unwind metadata are fine,
# but relocations applied to the extracted code would make it unsafe to embed.
if llvm-readelf -r "$work/state.o" | grep -Eq "Relocation section '\\.rel(a)?\\.text\\.axia_mmu_state'"; then
    echo 'reader code has relocations' >&2; exit 1
fi
llvm-objcopy --only-section=.text.axia_mmu_state -O binary "$work/state.o" "$work/rust-mmu-state.bin"
test -s "$work/rust-mmu-state.bin"
cd "$work"
clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/mmu-state-payload.S" -o payload.o
clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/mmu-state-qemu.S" -o test.o
ld.lld -m armelf -T "$root/axia-boot/virt/virt.ld" -e _start test.o payload.o -o test.elf
timeout 30s qemu-system-arm -M virt,secure=off,virtualization=off -cpu cortex-a7 -m 128M -smp 1 -nic none \
    -nographic -semihosting-config enable=on,target=native -kernel test.elf
clang --target=armv7-none-eabi -DAXIA_QEMU_CORRUPT_SELECTOR -c "$root/tools/wince-diagnostic/mmu-state-payload.S" -o payload-bad.o
ld.lld -m armelf -T "$root/axia-boot/virt/virt.ld" -e _start test.o payload-bad.o -o test-bad.elf
status=0
timeout 30s qemu-system-arm -M virt,secure=off,virtualization=off -cpu cortex-a7 -m 128M -smp 1 -nic none \
    -nographic -semihosting-config enable=on,target=native -kernel test-bad.elf || status=$?
if [[ $status -ne 1 ]]; then
    echo "corrupted selector returned unexpected QEMU status $status" >&2; exit 1
fi
echo 'ARM MMU register reader passed on QEMU Cortex-A7'
