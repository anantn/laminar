#!/bin/bash
# Speech from a viewer into a Mac host that is busy with pictures (about
# 40 s, or MS RATE for one case). Touches no sound device and needs no permission.
# SRC=folder judges the host files of another checkout.
set -euo pipefail
cd "$(dirname "$0")/../.."
src=${SRC:-.} lib=${LIVE_LIB:-target/release/liblaminar_live.a}
mkdir -p target/swift-cache
speech=target/speech.f32
if [ ! -s $speech ]; then
  say -v Samantha -o target/speech.wav --data-format=LEF32@48000 \
    "The quick brown fox jumps over the lazy dog. Please open the second window on the left and read me the first three lines. She sells sea shells by the sea shore, and nine times out of ten the weather is fine."
  "${PYTHON:-python3}" - target/speech.wav $speech <<'P'
import random, struct, sys
b = open(sys.argv[1], 'rb').read()
at = 12
while b[at:at + 4] != b'data': at += 8 + struct.unpack_from('<I', b, at + 4)[0]
n = struct.unpack_from('<I', b, at + 4)[0]
pcm = [0.] * 48000 + list(struct.unpack_from('<%df' % (n // 4), b, at + 8))
# A real microphone is never quite silent, and total silence isn't sent.
random.seed(1)
pcm = [x + random.uniform(-0.001, 0.001) for x in pcm]
open(sys.argv[2], 'wb').write(struct.pack('<%df' % len(pcm), *pcm))
P
fi
name=$(basename "$(cd "$src" && pwd)")
cat "$src/hosts/mac/HostAudio.swift" "$src/hosts/mac/Microphone.swift" tests/conform/voice.swift >target/voice-busy-$name.swift
xcrun swiftc -O -parse-as-library -module-cache-path target/swift-cache -import-objc-header core/live/include/Live.h \
  target/voice-busy-$name.swift "$lib" -o target/voice-busy-$name
one() { # port, MS RATE [--spoil]
  local port=$1 rc=0 out
  shift
  out=$(PORT=$port target/voice-busy-$name --no-audio "$@" $speech 2>/dev/null) || rc=$?
  grep -E '^(opened|pictures|wrong|holes|PASS|FAIL)' <<<"$out" | paste -s -d ' ' -
  return $rc
}
if [ $# -ge 2 ]; then one 49889 "$@"; exit; fi
# All at once: they mostly wait.
port=49890 jobs=()
for pictures in "0 60" "8 120" "16 40" "21 48" "35 25" "0 60 --open" "21 48 --open" "35 25 --open"; do
  port=$((port + 1))
  one $port $pictures & jobs+=($!)
done
failed=0
for job in "${jobs[@]}"; do wait "$job" || failed=1; done
if one 49889 0 60 --spoil; then echo "a spoilt recording passes"; failed=1; fi
exit $failed
