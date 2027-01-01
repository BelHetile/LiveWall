#!/bin/bash
# What the button "Replace macOS Wallpaper" does, step by step, on a Mac whose own wallpaper has no name.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
for one in origin ax; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep error; done
store="$HOME/Library/Application Support/com.apple.wallpaper/Store/Index.plist"
trace=/tmp/lw-trace.txt
ax() { AX_ANY=1 "$run/ax" "$@"; }
mark() { echo "$(date +%T) ## $1" | tee -a "$trace"; }
kept() { python3 probe/store.py | grep -E 'desktop first:|SystemDefault' | sed -E 's/ +/ /g' | tr '\n' ' ' | cut -c1-330; echo; }
sheet() { ax tree 45 | sed -n '/ Sheet/,/^ [A-Z][a-zA-Z]* /p' | grep -E 'StaticText|Button' | cut -c1-200; }
report() { ctl desktop | json "[(s['space'][:4] or 'first', s['state'], s['captured'], s.get('blocked_reason')) for s in data['surfaces']], data['error']"; }
quiet='{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}'
sw_vers | tr '\n' ' '; echo; cp "$store" "$run/store-first.plist"; rm -f "$trace"
ls -l /System/Library/CoreServices/DefaultDesktop.heic; ls -lL /System/Library/CoreServices/DefaultDesktop.heic
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
rm -f "$store"; killall WallpaperAgent; sleep 5; echo "before: $(kept)"

echo; echo "=== the same call by hand, without LiveWall"
"$run/origin" png "$run/plain.png"; "$run/origin" set "$run/plain.png"; sleep 2; echo "a picture over the nameless one: $(kept)"
"$run/origin" set /System/Library/CoreServices/DefaultDesktop.heic; sleep 2; echo "the picture of macOS by its name: $(kept)"; "$run/origin" get | tr '\n' ' '; echo; shot give-mac
rm -f "$store"; killall WallpaperAgent; sleep 5; echo "the nameless one again: $(kept)"

echo; echo "=== LiveWall"
use fixed; fresh; start; sleep 3; ctl settings set "$quiet" >/dev/null
ctl library add "$run"/{green,red}.png "$run/blue.mp4" >/dev/null; sleep 4
mark "green"; ctl apply --item "$(titled green)" --target default >/dev/null; sleep 4; kept; report
open "$app"; sleep 4; ax raise
mark "red for the lock screen, an image"; ax click "StaticText:red"; sleep 1; ax press "RadioButton:Lock Screen"; sleep 1; ax key 37 cmd shift; sleep 3; shot give-red; sheet; ax press "Button:Cancel"; sleep 1; kept; report
mark "blue for the lock screen, a video"; ax click "StaticText:blue"; sleep 1; ax key 37 cmd shift; sleep 4; shot give-blue; sheet; ax press "Button:Cancel"; sleep 1; kept; report
mark "the button"; ax press "Button:Replace macOS Wallpaper"; for _ in 1 2 3 4 5 6 7 8; do sleep 1; kept; done; report; shot give-after; sheet
mark "a real click on it"; ax click "Button:Replace macOS Wallpaper"; sleep 4; kept; report
mark "the button of the sheet"; ax click "StaticText:red"; sleep 1; ax key 37 cmd shift; sleep 3; sheet; ax press "Button:Replace macOS Wallpaper"; sleep 4; kept; report
mark "quit"; stop; sleep 1; kept
echo "=== trace"; cut -c1-700 "$trace"
echo "=== log"; logs 10m 60 | cut -c1-260
cp "$run/store-first.plist" "$store"; killall WallpaperAgent; fresh; rm -rf "$app"
