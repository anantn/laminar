#!/bin/bash
# bring.sh FOLDER: after the three programs of the service were built in FOLDER,
# builds laminar-allow.exe there again, now with all three inside. The app's copy
# sets the service up from those, never from files that lie beside it.
set -euo pipefail
from=$(cd "$1" && pwd)
mkdir -p "$from/brought"
cp "$from"/laminar-{keeper,door,allow}.exe "$from/brought/"
"$(dirname "$0")/../../../tools/strip-windows.sh" "$from"/brought/laminar-{keeper,door,allow}.exe
LAMINAR_PROGRAMS=$from/brought cargo build --release --target x86_64-pc-windows-gnu -p laminar-keeper --bin laminar-allow
