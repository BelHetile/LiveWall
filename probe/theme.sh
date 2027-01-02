#!/bin/bash
# What the open windows look like when macOS changes between light and dark, in the grid and in the list, and back.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/ax.swift -o "$run/ax" 2>&1 | grep error
ax() { AX_ANY=1 "$run/ax" "$@"; }
dark() { osascript -e "tell application \"System Events\" to tell appearance preferences to set dark mode to $1"; sleep 2; }
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; dark false; start; sleep 3
ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false}' >/dev/null
ctl library add "$run"/{green,red}.png "$run"/{blue,gold,busy}.mp4 "$run/anim.gif" "$root/probe/clock" >/dev/null; sleep 4
for n in $(seq 1 14); do cp "$run/green.png" "$run/more $n.png"; done; ctl library add "$run/more "*.png >/dev/null; sleep 3
ctl folder create "A Folder" >/dev/null; ctl playlist create "A Playlist" --item "$(titled green)" --item "$(titled red)" >/dev/null
open "$app"; sleep 3; ax click "StaticText:blue"; sleep 2; shot theme-1-light
dark true; shot theme-2-dark-while-open
ax key 19 cmd; sleep 2; shot theme-3-dark-list; dark false; shot theme-4-light-list-while-open; ax key 18 cmd; sleep 1; dark true; sleep 1; dark false; shot theme-5-light-again
ax key 43 cmd; sleep 2; shot theme-6-settings-light; dark true; shot theme-7-settings-dark-while-open; ax key 53; sleep 1
for tab in 2 3 4 5 6; do :; done
ctl settings set '{"language":"ru"}' >/dev/null; sleep 2; shot theme-8-russian-dark; dark false; shot theme-9-russian-light
press 'tell process "LiveWall" to click (first button of (first window whose name starts with "LiveWall") whose subrole is "AXCloseButton")' >/dev/null; dark true; open "$app"; sleep 2; shot theme-10-opened-in-dark
echo "--- the keys: down six rows and back"
ax raise; ax click "StaticText:blue"; for k in 1 2 3 4; do ax key 125 >/dev/null; sleep 0.6; done; shot theme-11-keys-down; for k in 1 2 3 4; do ax key 126 >/dev/null; sleep 0.6; done; shot theme-12-keys-up
dark false; stop; logs 10m 40 | grep -E -i 'warn|error|fault|crash|ips' | cut -c1-260 | tail
