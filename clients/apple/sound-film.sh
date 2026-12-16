#!/bin/bash
# The far end of sound-gap-test.sh --film: on a Linux computer, a private screen
# and sound server with a Laminar host, playing a film with a flash and a beep
# once a second. Needs Xvfb, pulseaudio, ffmpeg and ffplay. Prints the code.
# sound-film.sh HOST-PROGRAM ADDRESS:PORT SECONDS CLIP
set -eu
host=$(realpath "$1") at=$2 time=$3 clip=$(realpath "$4") screen=:187
[[ -e /tmp/.X11-unix/X187 ]] && { echo "display $screen is taken"; exit 1; }
work=$(mktemp -d) p=()
mkdir -m 700 "$work/.laminar"
trap 'kill ${p[@]} 2>/dev/null; sleep 1; tail -5 "$work/host"; rm -rf "$work"' EXIT
nice ffmpeg -v error -stream_loop -1 -i "$clip" \
  -f lavfi -i 'aevalsrc=if(lt(mod(t\,1)\,0.05)\,0.4\,0.2)*sin(2*PI*440*t):s=48000:c=mono' \
  -vf 'drawbox=x=iw*3/8:y=ih*3/8:w=iw/4:h=ih/4:color=black:t=fill,drawbox=x=iw*3/8:y=ih*3/8:w=iw/4:h=ih/4:color=white:t=fill:enable=lt(mod(t\,1)\,0.1)' \
  -map 0:v -map 1:a -ac 2 -t "$time" -c:v libx264 -preset fast -crf 18 -c:a pcm_s16le "$work/film.mkv"
export HOME=$work XDG_RUNTIME_DIR=$work DISPLAY=$screen PULSE_SERVER=unix:$work/socket
# Without the session's bus: another private sound server can hold the name there.
export DBUS_SESSION_BUS_ADDRESS=unix:path=$work/none DBUS_SYSTEM_BUS_ADDRESS=unix:path=$work/none
Xvfb $screen -screen 0 1920x1080x24 -nolisten tcp -ac 2>/dev/null & p+=($!)
pulseaudio -n --daemonize=no --use-pid-file=no --realtime=no --disable-shm --exit-idle-time=-1 \
  -L "module-native-protocol-unix socket=$work/socket auth-anonymous=1" -L "module-null-sink sink_name=film rate=48000" 2>"$work/pulse.log" & p+=($!)
sleep 2
"$host" $screen "$at" --pair --pair-auto >"$work/host" 2>&1 & p+=($!)
for _ in {1..50}; do code=$(awk '/^Pair / {print $2}' "$work/host" | tail -1); [[ -n $code ]] && break; sleep .1; done
echo "CODE $code"
SDL_AUDIODRIVER=pulseaudio ffplay -v error -nostats -autoexit -fs "$work/film.mkv" || true
