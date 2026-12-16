#!/bin/bash
set -euo pipefail
dir=${1:-out/runs/audio1}
mkdir -p "$dir"
say -o "$dir/source.aiff" "Good morning. Please check the next appointment on my calendar. What time should I leave if the train takes thirty five minutes? Write down three things for the trip. A blue jacket, two pairs of shoes, and a small flashlight. Now read that list back to me. Thank you."
afconvert -f WAVE -d LEI16@48000 -c 1 "$dir/source.aiff" "$dir/source.wav"
