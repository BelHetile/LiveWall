#!/bin/bash
# Two desktops and two displays with the present tree: windows, the pictures of macOS, what is left after quitting and a crash.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
for one in gap pics veil; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep error; done
apply() { ctl apply --item "$1" --target default "${@:2}" >/dev/null; }
choose() { ctl apply --item "$1" --target space --target-id "$2" >/dev/null; }
state() { echo "$1: screen $(look); windows $(windows); macOS keeps $("$run/pics")"; }
watch() { "$run/gap" 3 > "$run/gap.txt" & local eye=$!; sleep 0.5; turn "$2" 0; wait $eye; echo "$1: $(cat "$run/gap.txt")"; }

echo "=== facts"; sw_vers | tr '\n' ' '; echo; "$run/facts" | grep -E '^(separate|screen|display)'
echo "=== a video in a window that is still invisible"
( cd "$run" && mkdir -p out && perl -e 'alarm shift; exec @ARGV' 90 ./veil 2>&1 | head -14 )
state "before LiveWall"

use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}' >/dev/null
ctl library add "$run"/{green,red}.png "$run"/{blue,gold,clock}.mp4 "$run/anim.gif" >/dev/null; sleep 4; conceal
green=$(titled green); red=$(titled red); blue=$(titled blue); gold=$(titled gold); clock=$(titled clock); gif=$(titled anim)

echo; echo "=== starting (own picture, then blue; nothing in between)"
apply "$blue"; sleep 3; stop; sleep 1; echo "without LiveWall: $(look)"
"$run/flash" 9 > "$run/flash.txt" & eye=$!; sleep 0.5; open "$app"; wait $eye; echo "start with a video: $(cut -c1-420 "$run/flash.txt")"; start; conceal
apply "$green"; sleep 2; stop; sleep 1
"$run/flash" 9 > "$run/flash.txt" & eye=$!; sleep 0.5; open "$app"; wait $eye; echo "start with a picture: $(cut -c1-420 "$run/flash.txt")"; start; conceal

echo; echo "=== two desktops"
apply "$clock"; sleep 12; state "one desktop, the clock after 12 s"
echo "adding a desktop: $(add_space)"; sleep 3; second=$("$run/pics" last); echo "its name: $second"
state "added, nobody was there"
watch "first visit" 124; state "on the second"
watch "back" 123; state "on the first, the clock goes on"
choose "$red" "$second"; sleep 3; state "red for the second, seen from the first"
watch "to the second" 124; state "on the second"
watch "back" 123; state "on the first"
choose "$gold" "$second"; sleep 3; watch "to a video on the second" 124; state "on the second"
seam "picture chosen while looking at it" ctl apply --item "$red" --target space --target-id "$second"
seam "video chosen while looking at it, fade of 1 s" ctl apply --item "$gold" --target space --target-id "$second" -t fade --duration 1
turn 123 2
before=$(seconds "$(pid)"); for _ in $(seq 10); do turn 124 1; turn 123 1; done; echo "20 switches took LiveWall $(less "$(seconds "$(pid)")" "$before") s of processor time"
stop; sleep 1; state "after quitting"
start; sleep 4; conceal; state "started again"
choose "$red" "$second"; sleep 2; pkill -9 -x LiveWall; sleep 1; state "after a crash"
start; sleep 4; conceal; state "started after the crash"; stop; sleep 1; state "and quit"
ls "$support" | tr '\n' ' '; echo

echo; echo "=== a second display"
start; sleep 3; conceal; apply "$green"; sleep 2; state "one display, green"
"$run/second" 75 & extra=$!; sleep 9; "$run/facts" | grep -E '^(separate|screen|display)'; state "two displays"
apply "$red"; sleep 3; state "red for all"
apply "$gif"; sleep 3; state "a GIF for all"
apply "$blue"; sleep 3; state "a video for all"
apply "$green"; sleep 3; watch "to the second desktop" 124; state "there"
turn 123 2; stop; sleep 1; state "quit with two displays"
start; sleep 5; conceal; state "started with two displays"; pkill -9 -x LiveWall; sleep 1; state "crashed with two displays"
start; sleep 5; conceal; state "started once more"
wait $extra; sleep 5; state "the second display is gone"
"$run/second" 12 & extra=$!; sleep 8; state "and here again"; wait $extra; sleep 4
stop; sleep 1; state "quit"; ls "$support" | tr '\n' ' '; echo

echo; echo "=== a desktop in full screen, a lock"
start; sleep 4; conceal; apply "$clock"; sleep 15; echo "the clock after 15 s: $(look)"
open -a TextEdit "$root/probe/common.sh"; sleep 3; press 'set value of attribute "AXFullScreen" of window 1 of process "TextEdit" to true' >/dev/null; sleep 4
echo "full screen: windows $(windows); now $(now); next: $(ctl next | head -c 160)"; sleep 1; echo "now $(now)"
press 'set value of attribute "AXFullScreen" of window 1 of process "TextEdit" to false' >/dev/null; sleep 4; osascript -e 'quit app "TextEdit"'; sleep 2; state "back"
apply "$clock"; sleep 15; echo "the clock: $(look)"; "$run/post" com.apple.screenIsLocked; sleep 3; echo "locked: $(look); $(windows)"
"$run/post" com.apple.screenIsUnlocked; sleep 2; echo "unlocked: $(look); $(windows)"
stop; sleep 1; state "the end"
echo; echo "=== an old picture nobody wrote down"
start; sleep 4; conceal; apply "$red"; sleep 3; state "red"; pkill -9 -x LiveWall; sleep 1; rm -f "$support/swap-state.json"; state "crashed, the notes are gone"
start; sleep 5; conceal; state "started"; stop; sleep 1; state "quit, wanted DefaultDesktop.heic"
echo "=== log"; logs 25m 60 | grep -E -i 'warn|error|fault|crash|ips' | cut -c1-260 | tail -40
