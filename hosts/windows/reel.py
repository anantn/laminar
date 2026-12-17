"""Extract the 360 full-screen records of a native 60 Hz mirror tap."""
import struct
import sys
from pathlib import Path


def extract(source, output):
    with source.open('rb') as src, output.open('xb') as dst:
        count = 0
        while header := src.read(20):
            _, generation, scene, length = struct.unpack('<QIII', header)
            if generation or length > 1920 * 1080 * 4 + 65536:
                raise ValueError('expected a native source tap')
            data = src.read(length)
            if len(data) != length:
                raise ValueError('truncated tap')
            if scene == 5:
                dst.write(header)
                dst.write(data)
                count += 1
        if count != 360:
            raise ValueError(f'expected 360 full-screen samples, found {count}')


if __name__ == '__main__':
    extract(Path(sys.argv[1]), Path(sys.argv[2]))
