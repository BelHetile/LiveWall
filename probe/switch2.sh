#!/bin/bash
# What every kind of wallpaper costs while another account has the screen.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/listen.swift -o "$run/listen" 2>&1 | grep error; swiftc -O probe/switch.swift -o "$run/switch" 2>&1 | grep error
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=30 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 8 -c:v libx264 -pix_fmt yuv420p -c:a aac -shortest "$run/sound.mp4"
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"volume":0.5,"muted":false,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0,"transition":{"kind":"none"}}' | head -c 60; echo
ctl library add "$run/sound.mp4" "$run/anim.gif" "$root/probe/clock" "$root/probe/scene" | json "[(r['status'], r['title'], r['reason']) for r in data['results']]"; sleep 3; ctl unmute >/dev/null
ctl set-item "$(titled sound)" --volume 0.5 >/dev/null; conceal
helpers() { pgrep -f 'com.apple.WebKit|VTDecoderXPCService' | tr '\n' ' '; }
state() {
  local a b c d; a=$(seconds "$(pid)"); c=$(seconds "$(helpers)"); sleep 6; b=$(seconds "$(pid)"); d=$(seconds "$(helpers)")
  echo "$1: CPU $(less "$b" "$a") s and helpers $(less "$d" "$c") s of 6; $(now)"
  ctl status | json "'   ' + ', '.join('%s %s' % (key, data.get(key)) for key in ('playing', 'paused', 'paused_by', 'pause_reason', 'muted', 'locked'))"
  pmset -g assertions | grep -i -E 'coreaudiod|LiveWall' | cut -c1-150
}
round() { for one in sound anim "Probe Page" Moving; do ctl apply --item "$(titled "$one")" >/dev/null; sleep 4; state "$1, $one"; done; }
round "on the screen"; shot switch2-1
"$run/listen" 90 > "$out/listen2.txt" & sleep 1
"$run/switch"; sleep 5; round "at the login window"; shot switch2-2
cat "$out/listen2.txt"; logs 6m 12 | cut -c1-240