#!/bin/bash
# From the workspace root, on Linux.
set -euo pipefail
mkdir -p target/linux
g++ -std=c++20 -Wall -Wextra -Icore/live/include tests/conform/linux_pads.cpp -o target/linux/pads
target/linux/pads
