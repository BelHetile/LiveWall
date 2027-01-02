#!/bin/bash
# What LiveWall does while another account has the screen, and when the sound system is started again.
source probe/common.sh
prepare
echo "=== the sound system is started again"
TRY_KILL=1 cargo test --locked -p livewall --lib -- --ignored --nocapture try_restart 2>&1 | grep -E 'opened|after|killed|again|heard|ExitStatus|exit status|test result|error' | head -30
bash probe/make.sh || exit 1
swiftc -O probe/listen.swift -o "$run/listen" 2>&1 | grep error; swiftc -O probe/switch.swift -o "$run/switch" 2>&1 | grep error
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=30 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 8 -c:v libx264 -pix_fmt yuv420p -c:a aac -shortest "$run/sound.mp4"
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"volume":0.5,"muted":false,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0,"transition":{"kind":"none"}}' | head -c 60; echo
ctl library add "$run/sound.mp4" >/dev/null; sleep 2; ctl unmute >/dev/null; ctl set-item "$(titled sound)" --volume 0.5 >/dev/null; ctl apply --item "$(titled sound)" >/dev/null; sleep 4
state() { local a b; a=$(seconds "$(pid)"); sleep 5; b=$(seconds "$(pid)"); echo "$1: CPU $(less "$b" "$a") s of 5, $(now); status $(ctl status | json "{key: data.get(key) for key in ('paused', 'playing', 'reasons', 'reason', 'muted', 'why')}")"; pmset -g assertions | grep -i -E 'coreaudiod|LiveWall' | cut -c1-160; }
echo "=== another account"; "$run/listen" 60 > "$out/listen.txt" & sleep 1
state "before"; shot switch-1; "$run/switch"; sleep 5; state "at the login window"; shot switch-2; sleep 2
echo "the sessions: $(who | tr '\n' ';')"; cat "$out/listen.txt"
logs 5m 12 | cut -c1-240