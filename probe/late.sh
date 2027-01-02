#!/bin/bash
# What a video shows while it repeats, when its pictures begin after its sound or end before it, and its still.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
for one in loop mean onscreen; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep 'error:'; done
ff() { ffmpeg -y -loglevel error "$@"; }
ff -f lavfi -i "color=c=0x2060e0:size=1280x720:rate=30:duration=2" -c:v libx264 -pix_fmt yuv420p "$run/whole.mp4"
ff -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2.6" -c:a aac "$run/long.m4a"
ff -itsoffset 0.5 -i "$run/whole.mp4" -i "$run/long.m4a" -map 0:v -map 1:a -c copy "$run/late.mp4"
ff -itsoffset 0.06 -i "$run/whole.mp4" -i "$run/long.m4a" -map 0:v -map 1:a -c copy "$run/little.mp4"
ff -i "$run/whole.mp4" -i "$run/long.m4a" -map 0:v -map 1:a -c copy "$run/tail.mp4"
echo "=== macOS alone, a green window below the video"
for f in whole late little tail; do for range in "" range; do
  "$run/loop" "$run/$f.mp4" 9 $range > "$run/loop.txt" 2>&1 & sleep 1.5; echo "$f $range: $("$run/flash" 6)"; wait; tr '\n' ' ' < "$run/loop.txt" | cut -c1-300; echo
done; done
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0,"transition":{"kind":"none"}}' >/dev/null
ctl library add "$run"/{red.png,whole.mp4,late.mp4,little.mp4,tail.mp4} | json "(data['added'], [i['reason'] for i in data['results'] if i['reason']])"; conceal
for f in whole late little tail; do
  ctl apply --item "$(titled red)" >/dev/null; sleep 4; ctl apply --item "$(titled $f)" >/dev/null; sleep 3
  echo "=== $f: $(now), $("$run/flash" 8)"; one=$(pictures | tr ',' '\n' | head -1 | sed 's/^ *//'); echo "the picture of macOS: $(basename "$one"), $("$run/mean" "$one" 2>&1 | tail -1 | cut -c1-120)"
done
echo "=== put on the desktop while everything is paused"
for f in whole late; do ctl resume >/dev/null; ctl apply --item "$(titled red)" >/dev/null; sleep 3; ctl pause >/dev/null; ctl apply --item "$(titled $f)" >/dev/null; sleep 3; echo "$f: $(look), $(now)"; done; ctl resume >/dev/null
echo "=== the Lock Screen"; ctl apply-both "$(titled late)" | cut -c1-200; sleep 3; pictures
ls -l "$support/Thumbs" | tail -6; stop; logs 5m 20 | cut -c1-240