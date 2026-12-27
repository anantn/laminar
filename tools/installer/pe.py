"""The Authenticode digest of our Windows programs, before and after signing."""
import hashlib
import struct
import sys
from pathlib import Path


def image(data):
    """Check the layout we build. Hash all extra data, including NSIS's archive."""
    def need(ok):
        if not ok:
            raise ValueError("unexpected PE layout")

    def number(at):
        need(0 <= at <= len(data) - 4)
        return struct.unpack_from("<I", data, at)[0]

    pe = number(60)
    opt = pe + 24
    need(data[:2] == b"MZ" and 64 <= pe and data[pe:pe + 4] == b"PE\0\0")
    directories = {0x10b: 96, 0x20b: 112}.get(number(opt) & 0xffff)
    need(directories and number(opt + directories - 4) == 16)
    size = number(pe + 20) & 0xffff
    count = number(pe + 4) >> 16
    end = number(opt + 60)
    need(size == directories + 128 and 1 <= count <= 96)
    need(opt + size + 40 * count <= end <= len(data))
    for section in range(opt + size, opt + size + 40 * count, 40):
        length, start = number(section + 16), number(section + 20)
        if length:
            need(start == end and end + length <= len(data))
            end += length
        else:
            need(start == 0)

    checksum, entry = opt + 64, opt + directories + 32
    offset, length = number(entry), number(entry + 4)
    need(len(data) % 8 == 0)
    if length:
        need(end <= offset and offset + length == len(data) and offset % 8 == 0)
        need(8 < length <= 1 << 20)
        need(struct.unpack_from("<IHH", data, offset) == (length, 0x200, 2))
    else:
        need(offset == 0)
    limit = len(data) - length
    digest = hashlib.sha256()
    for start, stop in ((0, checksum), (checksum + 4, entry), (entry + 8, limit)):
        digest.update(memoryview(data)[start:stop])
    return (checksum, entry, limit, digest.hexdigest()), bool(length)


def manifest(data):
    """Whether the program has its manifest inside (type 24, number 1). Otherwise Windows reads one beside it."""
    pe = struct.unpack_from("<I", data, 60)[0]
    count, size = struct.unpack_from("<H12xH", data, pe + 6)
    opt = pe + 24
    wide = struct.unpack_from("<H", data, opt)[0] == 0x20b
    resources = struct.unpack_from("<I", data, opt + (112 if wide else 96) + 16)[0]
    for section in range(opt + size, opt + size + 40 * count, 40):
        _, at, length, start = struct.unpack_from("<4I", data, section + 8)
        if resources and at <= resources < at + length:
            base = start + resources - at
            break
    else:
        return False

    def inside(folder, number):
        names, numbers = struct.unpack_from("<HH", data, base + folder + 12)
        for i in range(names, names + numbers):
            is_, to = struct.unpack_from("<II", data, base + folder + 16 + 8 * i)
            if is_ == number and to >> 31:
                return to & 0x7fffffff
        return None

    kind = inside(0, 24)
    return kind is not None and inside(kind, 1) is not None


def check(before, after):
    original, signed = image(before)
    returned, certificate = image(after)
    if signed or not certificate or original != returned:
        raise ValueError("missing certificate or changed program")


def main(command, path, *args):
    data = path.read_bytes()
    if command == "check":
        check(data, Path(args[0]).read_bytes())
        return
    if command not in ("pin", "pad"):
        raise ValueError(command)
    padding = bytes(-len(data) % 8)
    (checksum, entry, limit, digest), signed = image(data + padding)
    if signed:
        raise ValueError("already signed")
    if command == "pin" and not manifest(data):
        raise ValueError("no manifest inside")
    if padding:
        with path.open("ab") as file:
            file.write(padding)
    if command == "pin":
        print(f'{{{checksum}, {entry}, {limit}, "{digest}"}}')


if __name__ == "__main__":
    try:
        main(sys.argv[1], Path(sys.argv[2]), *sys.argv[3:])
    except ValueError as error:
        sys.exit(f"{sys.argv[2]}: {error}")
