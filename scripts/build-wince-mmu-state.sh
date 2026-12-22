#!/usr/bin/env bash
# Build outside mounted Windows filesystems: old CeGCC cannot handle large inodes.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
out=${AXIA_WINCE_OUTPUT:-"$root/target/wince-diagnostic"}
cc=${AXIA_WINCE_CC:-arm-mingw32ce-gcc}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [[ -n ${AXIA_MMU_OBJECT:-} ]]; then
    cp -- "$AXIA_MMU_OBJECT" "$work/state.o"
else
    rustc --edition 2021 --target armv7a-none-eabi --crate-type lib --emit obj \
        -C opt-level=s -C relocation-model=pic "$root/tools/wince-diagnostic/rust-mmu-state.rs" -o "$work/state.o"
fi
if llvm-readelf -r "$work/state.o" | grep -Eq "Relocation section '\\.rel(a)?\\.text\\.axia_mmu_state'"; then
    echo 'reader code has relocations' >&2; exit 1
fi
llvm-objcopy --only-section=.text.axia_mmu_state -O binary "$work/state.o" "$work/rust-mmu-state.bin"
test -s "$work/rust-mmu-state.bin"
cp "$root/tools/wince-diagnostic/"{mmu-state-driver.c,mmu-state-launch.c,mmu-state-payload.S,mmu-state.def} "$work/"
cd "$work"
"$cc" -Os -Wall -Wextra -nostdlib -shared -Wl,-e,DllMain \
    mmu-state-driver.c mmu-state-payload.S mmu-state.def -lcoredll -o AXQRU016.DLL
"$cc" -Os -Wall -Wextra -nostdlib -Wl,-e,WinMainCRTStartup \
    mmu-state-launch.c -lcoredll -o AXIAP016.EXE
mkdir -p "$out"
cp AXQRU016.DLL AXIAP016.EXE "$out/"
echo 'Built AXIAP016.EXE and AXQRU016.DLL; not installed on the device.'
