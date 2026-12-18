"""Bounded, local competing build for the interactive minute."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def main(run):
    # Repeatedly optimize independent translation units. No build cache,
    # package locks, downloads, or executables. Keep the owner's work ahead.
    os.nice(10)
    workers = os.cpu_count() or 2
    compiler = subprocess.check_output(["xcrun", "--find", "clang++"], text=True).strip()
    code = "".join(f"""
        unsigned mix{i}(unsigned *p, int n) {{
          unsigned v = {i};
          for (int j=0; j<n; ++j) {{
            v ^= p[j] + (v << 7) + (v >> 3);
            p[j] = v * {2*i+1};
          }}
          return v;
        }}
        """ for i in range(320)).encode()
    epoch = float((run / "epoch").read_text())
    time.sleep(max(0, epoch + 4 - time.monotonic()))

    def build(_):
        units = 0
        while time.monotonic() < epoch + 52:
            subprocess.run([compiler, "-O2", "-x", "c++", "-c", "-", "-o", os.devnull],
                           input=code, check=True, timeout=15)
            units += 1
        return units

    with ThreadPoolExecutor(workers) as pool:
        counts = list(pool.map(build, range(workers)))
    (run / "compile.json").write_text(json.dumps(dict(workers=workers, units=counts)))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
