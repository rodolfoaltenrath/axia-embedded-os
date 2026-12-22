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

    if take(0, 7) != b'\x7fELF\x01\x01\x01' or len(data) < 52:
        raise ValueError('expected ELF32 little endian')
    etype, machine = struct.unpack_from('<HH', data, 16)
    version = U32.unpack_from(data, 20)[0]
    entry, phoff, shoff = struct.unpack_from('<III', data, 24)
    ehsize = struct.unpack_from('<H', data, 40)[0]
    phsize, phnum, shsize, shnum = struct.unpack_from('<HHHH', data, 42)
    if (etype != 3 or machine != 40 or version != 1 or ehsize != 52
            or phsize != 32 or shsize != 40 or not phnum or not shnum):
        raise ValueError('expected ARM PIE with normal ELF tables')
    take(phoff, phsize * phnum)
    take(shoff, shsize * shnum)
    segments = []
    dynamics = []
    for i in range(phnum):
        kind, offset, addr, _, filesz, memsz, flags, _ = PH.unpack_from(data, phoff + i * phsize)
        if kind == 3:
            raise ValueError('interpreter not supported')
        if kind == 7:
            raise ValueError('thread-local storage not supported')
        if kind == 2:
            dynamics.append((addr, offset, filesz, memsz))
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
    code_address = entry & ~1
    instruction_size = 2 if entry & 1 else 4
    if (not entry & 1 and entry % 4) or not any(
        start <= code_address and code_address + instruction_size <= start + size and flags & 1
        for start, _, _, size, flags in segments
    ):
        raise ValueError('entry outside executable segment')
    image = bytearray(segments[-1][1])
    for start, _, offset, size, _ in segments:
        image[start:start + size] = take(offset, size)
    def loaded_from(addr, offset, size):
        return any(start <= addr and addr + size <= start + filesz
                   and offset == fileoff + addr - start
                   for start, _, fileoff, filesz, _ in segments)

    if len(dynamics) != 1:
        raise ValueError('expected one dynamic segment')
    dyn_addr, dyn_offset, dyn_size, dyn_memsize = dynamics[0]
    if (not dyn_size or dyn_size != dyn_memsize or dyn_size % 8
            or not loaded_from(dyn_addr, dyn_offset, dyn_size)):
        raise ValueError('invalid dynamic segment')

    dynamic_sections = []
    relocation_sections = []
    for i in range(shnum):
        _, kind, flags, addr, offset, size, _, _, _, entsize = SH.unpack_from(data, shoff + i * shsize)
        if kind == 6:  # SHT_DYNAMIC
            dynamic_sections.append((addr, offset, size, flags, entsize))
        if kind not in (4, 9) or not (flags & 2):
            continue
        if kind != 9 or entsize != 8 or not size or size % 8 or not loaded_from(addr, offset, size):
            raise ValueError('unsupported allocated relocation table')
        relocation_sections.append((addr, offset, size))

    if (len(dynamic_sections) != 1
            or dynamic_sections[0][:3] != (dyn_addr, dyn_offset, dyn_size)
            or not dynamic_sections[0][3] & 2 or dynamic_sections[0][4] != 8):
        raise ValueError('dynamic section does not match segment')

    # Only the metadata used by this self-contained PIE is supported. In
    # particular, reject constructors, external dependencies, PLT and RELA.
    allowed = {4, 5, 6, 10, 11, 17, 18, 19, 21, 0x6ffffef5, 0x6ffffffa, 0x6ffffffb}
    tags = {}
    terminated = False
    for j in range(0, dyn_size, 8):
        tag, value = struct.unpack('<II', take(dyn_offset + j, 8))
        if terminated:
            if tag or value:
                raise ValueError('data after dynamic terminator')
        elif tag == 0:
            if value:
                raise ValueError('invalid dynamic terminator')
            terminated = True
        elif tag not in allowed or tag in tags:
            raise ValueError('unsupported or duplicate dynamic tag')
        else:
            tags[tag] = value
    if not terminated or tags.get(21, 0) != 0 or tags.get(0x6ffffffb, 0) & ~0x08000000:
        raise ValueError('unsupported dynamic table')
    if len(relocation_sections) != 1:
        raise ValueError('expected one allocated relocation table')
    rel_addr, rel_offset, rel_size = relocation_sections[0]
    if (tags.get(17) != rel_addr or tags.get(18) != rel_size or tags.get(19) != 8
            or tags.get(0x6ffffffa, rel_size // 8) != rel_size // 8 or rel_size // 8 > 64):
        raise ValueError('dynamic relocations do not match section')

    relocs = []
    for j in range(0, rel_size, 8):
        target, info = struct.unpack('<II', take(rel_offset + j, 8))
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
