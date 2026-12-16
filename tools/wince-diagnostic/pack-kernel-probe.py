"""Pack this ARM ELF32 PIE into a bounded image with R_ARM_RELATIVE fixups.

This experimental format is only for the CE/QEMU probe, not a boot image.
Reject unsupported dynamic relocations and overlapping load segments.
"""
import struct
import sys
from pathlib import Path

U32 = struct.Struct('<I')
PH = struct.Struct('<IIIIIIII')
SH = struct.Struct('<IIIIIIIIII')


def pack(data):
    def take(offset, length):
        if offset < 0 or length < 0 or offset + length > len(data):
            raise ValueError('truncated ELF')
        return data[offset:offset + length]

    if take(0, 6) != b'\x7fELF\x01\x01' or len(data) < 52:
        raise ValueError('expected ELF32 little endian')
    etype, machine = struct.unpack_from('<HH', data, 16)
    entry, phoff, shoff = struct.unpack_from('<III', data, 24)
    phsize, phnum, shsize, shnum = struct.unpack_from('<HHHH', data, 42)
    if etype != 3 or machine != 40 or phsize != 32 or shsize != 40 or not phnum or not shnum:
        raise ValueError('expected ARM PIE with normal ELF tables')
    take(phoff, phsize * phnum)
    take(shoff, shsize * shnum)
    segments = []
    for i in range(phnum):
        kind, offset, addr, _, filesz, memsz, flags, _ = PH.unpack_from(data, phoff + i * phsize)
        if kind == 3:
            raise ValueError('interpreter not supported')
        if kind != 1:
            continue
        if filesz > memsz or not memsz or addr + memsz > 1024 * 1024:
            raise ValueError('invalid load segment')
        take(offset, filesz)
        segments.append((addr, addr + memsz, offset, filesz, flags))
    segments.sort()
    if not segments or segments[0][0] != 0:
        raise ValueError('expected load image based at zero')
    if any(a[1] > b[0] for a, b in zip(segments, segments[1:])):
        raise ValueError('overlapping load segments')
    if not any(start <= entry < end and flags & 1 for start, end, _, _, flags in segments):
        raise ValueError('entry outside executable segment')
    image = bytearray(segments[-1][1])
    for start, _, offset, size, _ in segments:
        image[start:start + size] = take(offset, size)
    relocs = []
    for i in range(shnum):
        _, kind, flags, _, offset, size, _, _, _, entsize = SH.unpack_from(data, shoff + i * shsize)
        if kind == 6:  # SHT_DYNAMIC
            if entsize != 8 or size % 8:
                raise ValueError('invalid dynamic table')
            for j in range(0, size, 8):
                tag, _ = struct.unpack('<II', take(offset + j, 8))
                if tag == 1:
                    raise ValueError('external shared library not supported')
        if kind not in (4, 9) or not (flags & 2):
            continue
        if kind != 9 or entsize != 8 or size % 8:
            raise ValueError('unsupported allocated relocation table')
        for j in range(0, size, 8):
            target, info = struct.unpack('<II', take(offset + j, 8))
            if info != 23 or target % 4 or not any(start <= target and target + 4 <= end and fl & 2 for start, end, _, _, fl in segments):
                raise ValueError('unsupported or invalid relocation')
            if U32.unpack_from(image, target)[0] >= len(image):
                raise ValueError('relative target outside image')
            relocs.append(target)
    if len(set(relocs)) != len(relocs):
        raise ValueError('duplicate relocations')
    return struct.pack('<4sIII', b'AXKP', len(image), entry, len(relocs)) + b''.join(U32.pack(r) for r in relocs) + image


if __name__ == '__main__':
    if len(sys.argv) != 3:
        sys.exit('usage: pack-kernel-probe.py ELF OUTPUT')
    try:
        output = pack(Path(sys.argv[1]).read_bytes())
        with Path(sys.argv[2]).open('xb') as f:
            f.write(output)
        print(f'packed {len(output)} bytes')
    except (OSError, ValueError, struct.error) as error:
        sys.exit(str(error))
