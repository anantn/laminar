#!/bin/bash
# Generated tones only. The shared runner selects the Duo simulator.
set -euo pipefail
dir=${1:-out/runs/audio1}
AUDIO_SOURCE="$dir/source.wav" SCENARIO=audio OUT="$dir/loopback" bash clients/apple/emulate.sh lan studio
cp "$dir/loopback/"{down.f32,epoch.txt,received.wav} "$dir/"
target/release/examples/audio "$dir" live | tee "$dir/live.csv"
python3 - "$dir/down.f32" <<'PY'
from array import array
import cmath, sys
pcm = array('f',open(sys.argv[1],'rb').read())
assert len(pcm) > 48000*2*14
# Short windows tolerate the playout controller's small pitch corrections.
for channel in [0,1]:
    samples = pcm[channel::2]
    def amplitude(hz):
        kernel = [cmath.exp(-2j*cmath.pi*hz*i/48000) for i in range(960)]
        levels = [abs(sum(v*w for v,w in zip(samples[k:k+960],kernel)))/480
                  for k in range(0,len(samples)-959,960)]
        return sum(levels)/len(levels)
    levels = [amplitude(freq) for freq in (400,800)]
    print('Channel',channel,'mean 400 and 800 Hz amplitudes',levels)
    assert levels[channel] > .1 and levels[channel] > 10*levels[1-channel]
PY
