import importlib.util
import struct
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('packer', Path(__file__).with_name('pack-kernel-probe.py'))
packer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packer)


def fixture():
    image = bytearray(256)
    image[:6] = b'\x7fELF\x01\x01'
    struct.pack_into('<HH', image, 16, 3, 40)
    struct.pack_into('<III', image, 24, 0x60, 52, 160)
    struct.pack_into('<HHHH', image, 42, 32, 1, 40, 1)
    struct.pack_into('<IIIIIIII', image, 52, 1, 0, 0, 0, 256, 256, 7, 4)
    struct.pack_into('<I', image, 128, 144)
    struct.pack_into('<II', image, 136, 128, 23)
    struct.pack_into('<IIIIIIIIII', image, 160, 0, 9, 2, 136, 136, 8, 0, 0, 4, 8)
    return image


class PackerTests(unittest.TestCase):
    def test_packages_relative_fixup(self):
        packed = packer.pack(fixture())
        self.assertEqual(struct.unpack_from('<4sIIII', packed), (b'AXKP', 256, 0x60, 1, 128))
        self.assertEqual(packed[20:], fixture())

    def test_rejects_unsupported_and_out_of_bounds_relocations(self):
        for offset, value in [(140, 2), (136, 255), (128, 256)]:
            image = fixture()
            struct.pack_into('<I', image, offset, value)
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                packer.pack(image)

    def test_rejects_truncated_and_invalid_entry(self):
        with self.assertRaises(ValueError):
            packer.pack(fixture()[:100])
        image = fixture()
        struct.pack_into('<I', image, 24, 256)
        with self.assertRaises(ValueError):
            packer.pack(image)


if __name__ == '__main__':
    unittest.main()
