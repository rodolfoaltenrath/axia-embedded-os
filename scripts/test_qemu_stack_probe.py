"""Check that the QEMU watermark inspector rejects misleading captures."""
import unittest
from qemu_stack_probe import observed_written_bytes


class WatermarkTest(unittest.TestCase):
    def test_reports_deepest_changed_word(self):
        self.assertEqual(observed_written_bytes(b"\xa5" * 8 + b"\x00" * 4 + b"\xa5" * 4), 8)
        self.assertEqual(observed_written_bytes(b"\xa5" * 12 + b"\x01" * 4), 4)

    def test_rejects_unpainted_untouched_and_partial_captures(self):
        for data in (b"", b"\xa5" * 16, b"\x00" * 16, b"\xa5" * 15):
            with self.subTest(data=data), self.assertRaises(AssertionError):
                observed_written_bytes(data)


if __name__ == "__main__":
    unittest.main()
