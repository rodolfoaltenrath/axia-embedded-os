"""Generate the CE loader's expected packed-image metadata."""
import struct
import sys
from pathlib import Path

data = Path(sys.argv[1]).read_bytes()
magic, size, entry, count = struct.unpack_from('<4sIII', data)
if magic != b'AXKP' or count > 64 or len(data) != 16 + count * 4 + size:
    raise SystemExit('invalid packed image')
offsets = struct.unpack_from('<' + 'I' * count, data, 16)
value = 2166136261
for byte in data[16 + count * 4:]:
    value = ((value ^ byte) * 16777619) & 0xffffffff
header = f'''#define KERNEL_IMAGE_SIZE {size}UL
#define KERNEL_ENTRY {entry}UL
#define KERNEL_RELOCS {count}UL
#define KERNEL_FILE_SIZE {len(data)}UL
#define KERNEL_IMAGE_FNV 0x{value:08x}UL
static const unsigned long kernel_expected_relocs[] = {{{','.join(str(x) + 'UL' for x in offsets)}}};
'''
Path(sys.argv[2]).write_text(header, encoding='ascii')
