"""What a signature may change in the Windows programs, and that they have a manifest inside."""
import contextlib
import hashlib
import io
import struct
import tempfile
import unittest
from pathlib import Path

from installer import pe


def signed(data):
    out = bytearray(data)
    (checksum, entry, size, _), _ = pe.image(data)
    struct.pack_into("<I", out, checksum, 123)
    struct.pack_into("<II", out, entry, size, 4096)
    return out + struct.pack("<IHH", 4096, 0x200, 2) + b"x" * 4088


class Signing(unittest.TestCase):
    def test_only_the_signature_may_change(self):
        program = bytearray(1024)
        program[:2] = b"MZ"
        struct.pack_into("<I", program, 60, 128)
        struct.pack_into("<4sHH12xHHH", program, 128, b"PE\0\0", 0x8664, 1, 240, 2, 0x20b)
        struct.pack_into("<I", program, 152 + 60, 512)
        struct.pack_into("<I", program, 152 + 108, 16)
        struct.pack_into("<II", program, 152 + 240 + 16, 512, 512)
        program.extend(b"extra123")
        expected = hashlib.sha256(program[:216] + program[220:296] + program[304:]).hexdigest()
        self.assertEqual(pe.image(program)[0][-1], expected)
        after = signed(program)
        pe.check(program, after)
        for pos in (60, 152 + 144, 512, 1023, 1024, 1032, 1038):
            changed = after.copy()
            changed[pos] ^= 1
            self.assertRaises(ValueError, pe.check, program, changed)
        for bad in (program, after[:63], after[:1016], after[:-8], after + bytes(8)):
            self.assertRaises(ValueError, pe.check, program, bad)

    def test_the_manifest_has_to_be_inside(self):
        # One section with the folders type 24, number 1, language 1033.
        def program(kind):
            data = bytearray(1024)
            data[:2] = b"MZ"
            struct.pack_into("<I", data, 60, 128)
            struct.pack_into("<4sHH12xHHH", data, 128, b"PE\0\0", 0x8664, 1, 240, 2, 0x20b)
            struct.pack_into("<I", data, 152 + 60, 512)
            struct.pack_into("<I", data, 152 + 108, 16)
            struct.pack_into("<II", data, 152 + 112 + 16, 4096, 512)
            struct.pack_into("<4I", data, 152 + 240 + 8, 512, 4096, 512, 512)
            for at, number, to in ((0, kind, 1 << 31 | 24), (24, 1, 1 << 31 | 48), (48, 1033, 72)):
                struct.pack_into("<12xHHII", data, 512 + at, 0, 1, number, to)
            return data

        self.assertTrue(pe.manifest(program(24)))
        self.assertFalse(pe.manifest(program(16)))
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder, "host.exe")
            path.write_bytes(program(16))
            self.assertRaisesRegex(ValueError, "no manifest", pe.main, "pin", path)
            path.write_bytes(program(24))
            with contextlib.redirect_stdout(io.StringIO()) as out:
                pe.main("pin", path)
            self.assertIn(pe.image(program(24))[0][-1], out.getvalue())


if __name__ == "__main__":
    unittest.main()
