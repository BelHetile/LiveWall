#!/bin/bash
# Pictures of wallpapers that were added while the library window was closed, at its first opening and later.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/ax.swift -o "$run/ax" 2>&1 | grep error
ax() { AX_ANY=1 "$run/ax" "$@"; }
shut() { press 'tell process "LiveWall" to click (first button of (first window whose name starts with "LiveWall") whose subrole is "AXCloseButton")' >/dev/null; sleep 1; }
quiet='{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}'
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3; ctl settings set "$quiet" >/dev/null
echo "trusted: $(ax tree 1 | head -2 | tr '\n' ' ')"
ctl library add "$run"/{green,red}.png "$run/blue.mp4" >/dev/null; sleep 5
open "$app"; sleep 3; shot views-first
shut; echo "windows after closing: $(ax tree 1 | grep -c 'Window "')"
ctl library add "$run"/{gold,clock}.mp4 "$run/anim.gif" >/dev/null; sleep 5; open "$app"; sleep 2; shot views-again
shut; ctl library remove "$(titled red)" >/dev/null; sleep 1; open "$app"; sleep 2; shot views-removed
ax key 19 cmd; sleep 2; shot views-list; ax key 18 cmd; sleep 1
ax click "StaticText:gold"; sleep 2; shot views-selected
stop; fresh; rm -rf "$app"; logs 10m 40 | grep -E -i 'warn|error|fault|crash|ips' | cut -c1-260 | tail
