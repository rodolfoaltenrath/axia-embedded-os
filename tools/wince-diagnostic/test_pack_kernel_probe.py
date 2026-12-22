import importlib.util
import os
import struct
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('packer', Path(__file__).with_name('pack-kernel-probe.py'))
packer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packer)

IMAGE_SIZE = 384
TARGET = 200
REL = 208
DYNAMIC = 216
SECTIONS = 392


def fixture():
    # Tables are outside the mapped image; dynamic and relocation entries are
    # inside it, as they are in the linked probe.
    image = bytearray(512)
    image[:7] = b'\x7fELF\x01\x01\x01'
    struct.pack_into('<HH', image, 16, 3, 40)
    struct.pack_into('<I', image, 20, 1)
    struct.pack_into('<III', image, 24, 192, 52, SECTIONS)
    struct.pack_into('<H', image, 40, 52)
    struct.pack_into('<HHHH', image, 42, 32, 2, 40, 2)
    struct.pack_into('<IIIIIIII', image, 52, 1, 0, 0, 0, IMAGE_SIZE, IMAGE_SIZE, 7, 4)
    struct.pack_into('<IIIIIIII', image, 84, 2, DYNAMIC, DYNAMIC, DYNAMIC, 40, 40, 6, 4)
    struct.pack_into('<I', image, TARGET, 144)
    struct.pack_into('<II', image, REL, TARGET, 23)
    for i, pair in enumerate([(17, REL), (18, 8), (19, 8), (0x6ffffffa, 1), (0, 0)]):
        struct.pack_into('<II', image, DYNAMIC + i * 8, *pair)
    struct.pack_into('<IIIIIIIIII', image, SECTIONS, 0, 9, 2, REL, REL, 8, 0, 0, 4, 8)
    struct.pack_into('<IIIIIIIIII', image, SECTIONS + 40, 0, 6, 2, DYNAMIC, DYNAMIC, 40, 0, 0, 4, 8)
    return image


class PackerTests(unittest.TestCase):
    def test_packages_relative_fixup(self):
        packed = packer.pack(fixture())
        self.assertEqual(struct.unpack_from('<4sIIII', packed), (b'AXKP', IMAGE_SIZE, 192, 1, TARGET))
        self.assertEqual(packed[20:], fixture()[:IMAGE_SIZE])

    def test_rejects_unsupported_and_out_of_bounds_relocations(self):
        for offset, value in [(REL + 4, 2), (REL, 383), (TARGET, IMAGE_SIZE)]:
            image = fixture()
            struct.pack_into('<I', image, offset, value)
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                packer.pack(image)

    def test_rejects_truncated_and_invalid_entry(self):
        with self.assertRaises(ValueError):
            packer.pack(fixture()[:100])
        for entry in (IMAGE_SIZE, 194):
            image = fixture()
            struct.pack_into('<I', image, 24, entry)
            with self.subTest(entry=entry), self.assertRaises(ValueError):
                packer.pack(image)

    def test_rejects_incompatible_elf_headers(self):
        for offset, value in ((6, 0), (20, 2), (40, 0)):
            image = fixture()
            image[offset] = value
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                packer.pack(image)

    def test_rejects_unsupported_dynamic_features(self):
        # DT_NEEDED, DT_RELA, DT_JMPREL and DT_INIT all require loader work.
        for tag in (1, 7, 23, 12, 0x12345678):
            image = fixture()
            struct.pack_into('<I', image, DYNAMIC, tag)
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                packer.pack(image)

    def test_rejects_missing_duplicate_or_mismatched_dynamic_metadata(self):
        for offset, value in [
            (84, 0),                     # No PT_DYNAMIC.
            (DYNAMIC + 4, REL + 8),      # DT_REL points elsewhere.
            (DYNAMIC + 12, 16),          # DT_RELSZ differs from section.
            (DYNAMIC + 20, 4),           # Invalid DT_RELENT.
            (DYNAMIC + 28, 2),           # Wrong DT_RELCOUNT.
            (DYNAMIC + 8, 17),           # Duplicate DT_REL.
            (DYNAMIC + 32, 21),          # No DT_NULL.
            (SECTIONS + 40 + 4, 0),      # No SHT_DYNAMIC.
            (SECTIONS + 4, 0),           # Hidden relocation section.
            (SECTIONS + 16, REL + 8),    # Section file address inconsistent.
            (84 + 4, DYNAMIC + 8),       # Dynamic segment file address inconsistent.
        ]:
            image = fixture()
            struct.pack_into('<I', image, offset, value)
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                packer.pack(image)

    def test_rejects_tls_and_unterminated_or_extra_dynamic_entries(self):
        image = fixture()
        struct.pack_into('<I', image, 84, 7)  # PT_TLS.
        with self.assertRaises(ValueError):
            packer.pack(image)
        image = fixture()
        struct.pack_into('<II', image, DYNAMIC + 8, 0, 0)
        with self.assertRaises(ValueError):
            packer.pack(image)

    def test_rejects_overlapping_load_segments(self):
        image = fixture()
        struct.pack_into('<H', image, 44, 3)
        struct.pack_into('<IIIIIIII', image, 116, 1, 0, TARGET, TARGET, 16, 16, 6, 4)
        with self.assertRaises(ValueError):
            packer.pack(image)

    @unittest.skipUnless(os.environ.get('AXIA_TEST_ELF'), 'linked ARM ELF not provided')
    def test_linked_elf_rejects_mutated_dynamic_and_relocation_tables(self):
        original = Path(os.environ['AXIA_TEST_ELF']).read_bytes()
        packer.pack(original)
        shoff = struct.unpack_from('<I', original, 32)[0]
        shsize, shnum = struct.unpack_from('<HH', original, 46)
        sections = [(shoff + i * shsize, packer.SH.unpack_from(original, shoff + i * shsize))
                    for i in range(shnum)]
        rel_header, rel_section = next((at, sh) for at, sh in sections if sh[1] == 9 and sh[2] & 2)
        _, dyn_section = next((at, sh) for at, sh in sections if sh[1] == 6 and sh[2] & 2)
        rel_tag = next(at for at in range(dyn_section[4], dyn_section[4] + dyn_section[5], 8)
                       if struct.unpack_from('<I', original, at)[0] == 17)
        for offset, value in ((rel_header + 4, 0), (rel_section[4] + 4, 2),
                              (rel_tag, 1), (rel_tag + 4, rel_section[3] + 8)):
            image = bytearray(original)
            struct.pack_into('<I', image, offset, value)
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                packer.pack(image)


if __name__ == '__main__':
    unittest.main()
