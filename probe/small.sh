#!/bin/bash
# Small questions to macOS that need no LiveWall: turning pictures, the pictures of cut videos, a control that goes away.
set -u
root="$PWD"; run="$root/run/small"; mkdir -p "$run"; cd "$run"; sw_vers -productVersion
command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
for one in turned parts torn; do swiftc -O "$root/probe/$one.swift" -o "$one" 2>&1 | grep 'error:'; done
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1600x1000 -frames:v 1 -vf noise=alls=12 photo.png
for kind in jpeg heic tiff; do sips -s format $kind photo.png --out "photo.${kind/jpeg/jpg}" >/dev/null 2>&1; done
echo "=== turning"; ./turned photo.jpg photo.heic photo.png photo.tiff 2>&1 | cut -c1-500
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=640x360:rate=30:duration=9 -f lavfi -i sine=frequency=440:sample_rate=48000:duration=9.4 -c:v libx264 -g 60 -pix_fmt yuv420p -c:a aac nine.mp4
ffmpeg -y -loglevel error -i nine.mp4 -ss 3.3 -c copy cut-after.mp4; ffmpeg -y -loglevel error -ss 3.3 -i nine.mp4 -c copy -avoid_negative_ts make_zero cut-zero.mp4
echo "=== cut videos"; ./parts nine.mp4 cut-after.mp4 cut-zero.mp4
echo "=== a control that goes away"; NSZombieEnabled=YES MallocScribble=1 ./torn 2>&1 | tail -30