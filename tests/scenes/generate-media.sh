#!/bin/sh
set -eu
cd "$(dirname "$0")"
mkdir -p media
# Independent JPEGs allow exact indexed access without a playback clock.
ffmpeg -nostdin -hide_banner -loglevel error -y \
  -f lavfi -i 'testsrc2=size=640x360:rate=60:duration=10' \
  -f lavfi -i 'mandelbrot=size=640x360:rate=60:end_pts=600:maxiter=70' \
  -f lavfi -i 'life=size=640x360:rate=60:seed=73:ratio=0.32:death_color=0x102942:life_color=0xFFB874:mold=8' \
  -filter_complex '[0]format=yuv444p[a];[1]trim=end_frame=600,format=yuv444p[b];[2]trim=end_frame=600,format=yuv444p[c];[a][b][c]concat=n=3:v=1:a=0,noise=alls=6:allf=t+u:all_seed=42,format=yuvj444p[v]' \
  -map '[v]' -threads 4 -c:v mjpeg -q:v 3 -f mjpeg media/reel.mjpeg
ffprobe -v error -f mjpeg -show_entries packet=pos,size -of json media/reel.mjpeg > media/index.json
