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
    if [[ -n ${CARGO_TARGET_DIR:-} ]]; then
        if [[ $CARGO_TARGET_DIR = /* ]]; then
            target_dir=$CARGO_TARGET_DIR
        else
            target_dir=$root/$CARGO_TARGET_DIR
        fi
    else
        target_dir=$root/tools/wince-diagnostic/rust-kernel-probe/target
    fi
    library=$target_dir/armv7a-none-eabi/release/libaxia_wince_kernel_probe.a
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
rustc --edition 2021 -D warnings scripts/pack-kernel-probe.rs -o "$work/pack-kernel-probe"
mkdir -p "$work/target/wince-diagnostic"
reference=$work/target/wince-diagnostic/kernel-reference.rgb565
if [[ -n ${AXIA_KERNEL_REFERENCE:-} ]]; then
    cp -- "$AXIA_KERNEL_REFERENCE" "$reference"
else
    cargo run --locked --release -p axia-kernel --example probe-frame -- "$reference"
fi
if [[ -n ${AXIA_KERNEL_SEQUENCE:-} ]]; then
    cp -r -- "$AXIA_KERNEL_SEQUENCE" "$work/reference-sequence"
else
    cargo run --locked --release -p axia-kernel --example probe-sequence -- "$work/reference-sequence"
fi
ld.lld -m armelf -pie --no-dynamic-linker -e axia_kernel_probe --gc-sections \
    "$library" -o "$work/kernel.elf"
rustc --edition 2021 -D warnings --test scripts/pack-kernel-probe.rs -o "$work/pack-kernel-tests"
AXIA_TEST_ELF="$work/kernel.elf" "$work/pack-kernel-tests"
AXIA_TEST_ELF="$work/kernel.elf" python3 -m unittest discover -s tools/wince-diagnostic -p test_pack_kernel_probe.py
"$work/pack-kernel-probe" "$work/kernel.elf" \
    "$work/target/wince-diagnostic/axia-kernel-probe.axkp"
python3 tools/wince-diagnostic/pack-kernel-probe.py "$work/kernel.elf" "$work/python-reference.axkp"
cmp "$work/python-reference.axkp" "$work/target/wince-diagnostic/axia-kernel-probe.axkp"
cargo run --locked -p axia-tools --bin axia-probe-header -- \
    "$work/target/wince-diagnostic/axia-kernel-probe.axkp" "$work/rust-probe-info.h"
python3 tools/wince-diagnostic/kernel-probe-header.py \
    "$work/target/wince-diagnostic/axia-kernel-probe.axkp" "$work/python-probe-info.h"
cmp "$work/rust-probe-info.h" "$work/python-probe-info.h"
(
    cd "$work"
    clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/privileged-stack-trampoline.S" -o trampoline.o
    build_test() {
        clang --target=armv7-none-eabi -c "$root/tools/wince-diagnostic/rust-kernel-qemu.S" -o probe.o
        ld.lld -m armelf -T "$root/axia-boot/virt/virt.ld" -e _start probe.o trampoline.o "$library" -o test.elf
    }
    run_test() {
        timeout 60s qemu-system-arm -M virt,secure=off,virtualization=off -cpu cortex-a7 -m 128M -smp 1 -nic none \
            -nographic -semihosting-config enable=on,target=native -kernel test.elf
    }
    build_test
    run_test
    # Exercise AXK2 through the same loader and framebuffer comparison, while
    # retaining AXKP for the existing CE probes and subsequent experiments.
    "$work/pack-kernel-probe" --aligned=16 "$work/kernel.elf" "$work/aligned.axk2"
    cargo run --locked --manifest-path "$root/Cargo.toml" -p axia-tools --bin axia-package-inspect -- "$work/aligned.axk2" --base 0x1000
    if cargo run --locked --manifest-path "$root/Cargo.toml" -p axia-tools --bin axia-package-inspect -- "$work/aligned.axk2" --base 0x1004 >/dev/null 2>&1; then
        echo 'inspection accepted a misaligned AXK2 base' >&2
        exit 1
    fi
    cp target/wince-diagnostic/axia-kernel-probe.axkp legacy.axkp
    cp "$work/aligned.axk2" target/wince-diagnostic/axia-kernel-probe.axkp
    clang --target=armv7-none-eabi -DAXIA_ALIGNED_FORMAT=1 -c "$root/tools/wince-diagnostic/rust-kernel-qemu.S" -o probe.o
    ld.lld -m armelf -T "$root/axia-boot/virt/virt.ld" -e _start probe.o trampoline.o "$library" -o test.elf
    run_test
    echo 'AXK2 aligned load and rejection of misaligned base passed on QEMU Cortex-A7'
    cp legacy.axkp target/wince-diagnostic/axia-kernel-probe.axkp
    # Prove the comparison really rejects a one-byte difference.
    python3 -c 'from pathlib import Path; p = Path("target/wince-diagnostic/kernel-reference.rgb565"); b = bytearray(p.read_bytes()); b[0] ^= 1; p.write_bytes(b)'
    build_test
    status=0
    run_test || status=$?
    if [[ $status -ne 1 ]]; then
        echo "corrupted reference returned unexpected QEMU status $status" >&2
        exit 1
    fi
    # Restore the reference and build a distinct PIE entry which never
    # returns to the loader, then try it with IRQ masked and unmasked.
    python3 -c 'from pathlib import Path; p = Path("target/wince-diagnostic/kernel-reference.rgb565"); b = bytearray(p.read_bytes()); b[0] ^= 1; p.write_bytes(b)'
    ld.lld -m armelf -pie --no-dynamic-linker -e axia_qemu_handoff_entry --gc-sections \
        "$library" -o handoff.elf
    "$work/pack-kernel-probe" handoff.elf \
        target/wince-diagnostic/axia-handoff-probe.axkp
    build_handoff() {
        clang --target=armv7-none-eabi "$@" -c "$root/tools/wince-diagnostic/rust-kernel-handoff-qemu.S" -o handoff.o
        ld.lld -m armelf -T "$root/axia-boot/virt/virt.ld" -e _start handoff.o "$library" -o test.elf
    }
    build_handoff
    run_test
    build_handoff -DAXIA_HANDOFF_IRQ_UNMASKED=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: handoff rejected unmasked IRQ'* ]]; then
        echo "unmasked IRQ returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    build_handoff -DAXIA_HANDOFF_MMU=1
    run_test
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_BAD_PLAN=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: handoff layout rejected'* ]]; then
        echo "overlapping backing returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_WRONG_STATE=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: handoff rejected MMU/cache state'* ]]; then
        echo "wrong MMU/cache state returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_WRONG_ADDRESS=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: handoff rejected execution address'* ]]; then
        echo "wrong execution address returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_FRAGMENTED=1
    run_test
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_FRAGMENTED=1 -DAXIA_HANDOFF_SPLIT=1
    run_test
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_FRAGMENTED=1 -DAXIA_HANDOFF_BAD_FRAGMENT=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: handoff mapping rejected'* ]]; then
        echo "duplicate physical fragment returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_FRAGMENTED=1 -DAXIA_HANDOFF_WRONG_MAPPING=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: handoff mapping rejected'* ]]; then
        echo "wrong physical page order returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_NONIDENTITY_FRAME=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: handoff mapping rejected'* ]]; then
        echo "non-identity framebuffer returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    for negative in AXIA_HANDOFF_XN_IMAGE AXIA_HANDOFF_MANAGER_DOMAIN; do
        build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_FRAGMENTED=1 "-D${negative}=1"
        status=0
        output=$(run_test 2>&1) || status=$?
        if [[ $status -ne 1 || $output != *'AXIA: handoff permissions rejected'* ]]; then
            echo "$negative returned unexpected QEMU status $status: $output" >&2
            exit 1
        fi
    done
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_FRAGMENTED=1 -DAXIA_HANDOFF_READONLY_FRAME=1
    status=0
    output=$(run_test 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'AXIA: QEMU write translation fault confirmed'* ||
          $output != *'AXIA: handoff permissions rejected'* ]]; then
        echo "read-only framebuffer returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    ld.lld -m armelf -pie --no-dynamic-linker -e axia_qemu_interactive_entry --gc-sections \
        "$library" -o interactive.elf
    "$work/pack-kernel-probe" interactive.elf \
        target/wince-diagnostic/axia-interactive-probe.axkp
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_INTERACTIVE=1
    timeout 90s python3 "$root/scripts/qemu-kernel-handoff-interactive.py" test.elf "$work/reference-sequence"
    status=0
    output=$(timeout 90s python3 "$root/scripts/qemu-kernel-handoff-interactive.py" \
        test.elf "$work/reference-sequence" --fragmented-image target/wince-diagnostic/axia-interactive-probe.axkp 2>&1) || status=$?
    if [[ $status -ne 1 || $output != *'fragment backing mismatch in physical RAM'* ]]; then
        echo "contiguous backing returned unexpected QEMU status $status: $output" >&2
        exit 1
    fi
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_INTERACTIVE=1 -DAXIA_HANDOFF_FRAGMENTED=1
    timeout 90s python3 "$root/scripts/qemu-kernel-handoff-interactive.py" test.elf "$work/reference-sequence" \
        --fragmented-image target/wince-diagnostic/axia-interactive-probe.axkp
    build_handoff -DAXIA_HANDOFF_MMU=1 -DAXIA_HANDOFF_INTERACTIVE=1 -DAXIA_HANDOFF_FRAGMENTED=1 -DAXIA_HANDOFF_SPLIT=1
    timeout 90s python3 "$root/scripts/qemu-kernel-handoff-interactive.py" test.elf "$work/reference-sequence" \
        --fragmented-image target/wince-diagnostic/axia-interactive-probe.axkp
)
echo 'PIE loading and handoff with MMU/cache off and on passed on QEMU Cortex-A7'
