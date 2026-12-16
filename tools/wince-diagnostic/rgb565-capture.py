"""Convert a 480x272 top-down little-endian RGB565 capture to 24-bit BMP."""
import struct
import sys
from pathlib import Path

data = Path(sys.argv[1]).read_bytes()
if len(data) != 480 * 272 * 2:
    raise SystemExit('unexpected capture size')
pixels = bytearray()
for y in range(271, -1, -1):
    for x in range(480):
        value = struct.unpack_from('<H', data, (y * 480 + x) * 2)[0]
        r, g, b = (value >> 11) & 31, (value >> 5) & 63, value & 31
        pixels += bytes(((b << 3) | (b >> 2), (g << 2) | (g >> 4), (r << 3) | (r >> 2)))
header = struct.pack('<2sIHHI', b'BM', 54 + len(pixels), 0, 0, 54)
header += struct.pack('<IiiHHIIiiII', 40, 480, 272, 1, 24, 0, len(pixels), 0, 0, 0, 0)
with Path(sys.argv[2]).open('xb') as out:
    out.write(header + pixels)
