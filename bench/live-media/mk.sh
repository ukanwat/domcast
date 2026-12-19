#!/bin/bash
# Test media on the sandbox: 30 fps, 640x360, a white square flashes for one frame at every whole
# second while a 1 kHz beep plays for 50 ms (A/V sync), counter text burnt in. VP9 + Opus WebM.
set -e; cd "$(dirname "$0")"
ffmpeg -y -loglevel error -f lavfi -i "testsrc2=s=640x360:r=30:d=60,drawbox=x=560:y=20:w=60:h=60:color=white:t=fill:enable='lt(mod(t\,1)\,0.033)'" \
  -f lavfi -i "sine=f=1000:sample_rate=48000:d=60,volume=enable='gte(mod(t\,1)\,0.05)':volume=0" \
  -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -b:v 1M -g 60 -c:a libopus -b:a 96k -ac 2 av.webm
ls -la av.webm
# MSE: video and audio in their own WebM each (one SourceBuffer each, like a DASH/HLS player).
ffmpeg -y -loglevel error -i av.webm -an -c copy mse-v.webm
ffmpeg -y -loglevel error -i av.webm -vn -c copy mse-a.webm
