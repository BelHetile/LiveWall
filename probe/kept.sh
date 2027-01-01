#!/bin/bash
# Wallpapers of macOS that could not come back: they stay, until the user gives them up.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
for one in origin poll; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep error; done
store="$HOME/Library/Application Support/com.apple.wallpaper/Store/Index.plist"
again() { killall WallpaperAgent; sleep 5; }
asked() { "$run/origin" get 2>&1 | tr '\n' ' ' | sed -E 's/ +/ /g' | cut -c1-330; }
kept() { python3 probe/store.py | grep -E 'desktop first:|SystemDefault' | sed -E 's/ +/ /g' | tr '\n' ' ' | cut -c1-330; }
report() { ctl desktop | json "[(s['space'][:4] or 'first', s['state'], s['captured'], s.get('blocked_reason')) for s in data['surfaces']], data['error']"; }
state() { echo "$1: screen $(look); windows $(windows)"; echo "   macOS: $(asked)"; echo "   store: $(kept)"; }
quiet='{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}'
sw_vers | tr '\n' ' '; echo; cp "$store" "$run/store-first.plist"
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null

echo; echo "=== what macOS answers while its own helper starts again, with a picture on the desktop"
"$run/origin" png "$run/plain.png"; "$run/origin" set "$run/plain.png"; sleep 2; echo "calm: $("$run/poll" 1)"
"$run/poll" 8 > "$run/poll.txt" & eye=$!; sleep 1; killall WallpaperAgent; wait $eye; echo "helper ended at 1 s: $(cat "$run/poll.txt")"
"$run/poll" 6 > "$run/poll.txt" & eye=$!; sleep 1; "$run/post" com.apple.screenIsLocked; sleep 2; "$run/post" com.apple.screenIsUnlocked; wait $eye; echo "locked and unlocked: $(cat "$run/poll.txt")"
"$run/poll" 10 > "$run/poll.txt" & eye=$!; sleep 1; "$run/second" 5; wait $eye; echo "a second display for 5 s: $(cat "$run/poll.txt")"

steps() {
  use fixed; fresh; start; sleep 3; ctl settings set "$quiet" >/dev/null
  ctl library add "$run"/{green,red}.png "$run"/{blue,gold}.mp4 >/dev/null; sleep 3; conceal
  green=$(titled green); red=$(titled red); blue=$(titled blue)
  ctl apply --item "$green" --target default >/dev/null; sleep 4; state "LiveWall shows green"; echo "   report: $(report)"
  ctl apply --item "$blue" --target default >/dev/null; sleep 4; state "and blue"
  stop; open --env LW_UI_SELECT=blue "$app"; for _ in $(seq 60); do ctl status >/dev/null && break; sleep 0.5; done; sleep 2; open "$app"; sleep 6; echo "the tab: $(osascript probe/tab.applescript 'Lock Preview')"; sleep 2; shot "kept-$1-hint"
  echo "the button: $(osascript probe/tab.applescript 'Replace macOS Wallpaper')"; sleep 4; shot "kept-$1-after"; conceal
  state "given up"; echo "   report: $(report)"
  ctl apply --item "$red" --target default >/dev/null; sleep 4; state "red"
  stop; sleep 2; state "after quitting"; start; sleep 5; conceal; state "started again"; echo "   report: $(report)"
  stop; sleep 2; state "after quitting"; ls "$support" | tr '\n' ' '; echo
}
echo; echo "=== the wallpaper of a new Mac"
rm -f "$store"; again; state "before LiveWall"; steps new
echo; echo "=== a moving wallpaper of macOS"
python3 probe/store.py aerial 4C108785-A7BA-422E-9C79-B0129F1D5550; again; state "before LiveWall"; steps aerial
echo; echo "=== a moving wallpaper chosen while LiveWall runs"
"$run/origin" set "$run/plain.png"; sleep 2; start; sleep 4; conceal; state "LiveWall over a picture"
python3 probe/store.py aerial 4C108785-A7BA-422E-9C79-B0129F1D5550; again; state "chosen"
"$run/post" com.apple.screenIsLocked; sleep 1; "$run/post" com.apple.screenIsUnlocked; sleep 3; ctl apply --item "$(titled green)" --target default >/dev/null; sleep 4; state "after a lock and another wallpaper"; echo "   report: $(report)"
began=$(python3 -c 'import time; print(time.time())'); stop; echo "quit in $(python3 -c "import time; print(round(time.time() - $began, 1))") s"; sleep 1; state "after quitting"; ls "$support" | tr '\n' ' '; echo
began=$(python3 -c 'import time; print(time.time())'); start; echo "started in $(python3 -c "import time; print(round(time.time() - $began, 1))") s"; sleep 4; conceal; state "started again"; stop; sleep 1; state "quit"
cp "$run/store-first.plist" "$store"; again; rm -rf "$app"; fresh
echo "=== log"; logs 25m 60 | grep -E -i 'warn|error|fault|crash|ips' | cut -c1-260 | tail -30