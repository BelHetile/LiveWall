#!/bin/bash
# Whether white that is not its own is ever seen of a web wallpaper: when it is chosen, at the start, after its memory was
# released, after its process died and when its disk comes back. Both pages are dark from the first picture on.
# The colors of "flash" are divided by 40: 0.1.2 and 0.2.1 the pages, 4.0.0 the red picture, 6.6.6 white.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/mean.swift -o "$run/mean" 2>&1 | grep error
sw_vers -productVersion
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0,"transition":{"kind":"none"}}' | head -c 60; echo
page() { # title, color, the rest of the page
  mkdir -p "$run/$1"; printf '<!doctype html><meta charset="utf-8"><style>*{margin:0}html{background:%s}body{height:100vh}video{position:absolute;width:9px;height:9px;opacity:.01}</style><body>%s</body>' "$2" "$3" > "$run/$1/index.html"
  printf '{"title":"%s","type":"web","file":"index.html","contentrating":"Everyone","general":{"properties":{}}}' "$1" > "$run/$1/project.json"
}
page calm '#103060' ''; page film '#106030' '<video src="film.mp4" autoplay loop muted></video>'; cp "$run/busy.mp4" "$run/film/film.mp4"
d="$run/white.dmg"; v=/Volumes/LWWhite; hdiutil create -quiet -size 300m -fs APFS -volname LWWhite "$d" && hdiutil attach -quiet -nobrowse "$d"
ctl library add "$run/calm" "$run/film" "$run/red.png" | json "[(r['status'], r['title'], r['reason']) for r in data['results']]"; sleep 2
plan=$(ctl storage plan "$v" | json "data['plan']['id'] if 'plan' in data else data.get('id', data)"); ctl storage migrate "$plan" --consent | head -c 120; echo
for _ in $(seq 40); do sleep 1; ctl storage status | grep -q restart-required && break; done; stop; start; sleep 3; conceal
watch() { "$run/flash" "$2" > "$run/flash.txt" & local eye=$!; sleep 0.5; "${@:3}" >/dev/null 2>&1; wait $eye; echo "$1: $(cut -c1-420 "$run/flash.txt")"; }
macos() { local one; one=$(pictures | tr ',' '\n' | head -1 | sed 's/^ *//'); echo "   the picture of macOS: $(basename "$one"), $("$run/mean" "$one" 2>&1 | tail -1 | cut -c60-140)"; }
pull() { hdiutil detach -quiet -force "$v"; sleep "$1"; hdiutil attach -quiet -nobrowse "$d"; }
red=$(titled red)
for name in calm film; do
  item=$(titled "$name"); echo "=== $name"
  for n in 1 2 3; do ctl apply --item "$red" >/dev/null; sleep 2; watch "chosen $n" 4 ctl apply --item "$item"; done; macos
  ctl settings set '{"transition":{"kind":"fade","duration":1.0}}' >/dev/null; ctl apply --item "$red" >/dev/null; sleep 3; watch "chosen with a fade" 5 ctl apply --item "$item"; ctl settings set '{"transition":{"kind":"none"}}' >/dev/null
  for n in 1 2 3; do stop; watch "start $n" 7 open "$app"; start; done; conceal
  ctl settings set '{"stop_after_seconds":5}' >/dev/null
  for n in 1 2; do ctl pause >/dev/null; sleep 9; watch "goes on after its memory was released $n" 4 ctl resume; done; ctl settings set '{"stop_after_seconds":0}' >/dev/null
  for n in 1 2; do watch "its process dies $n" 5 pkill -9 -f com.apple.WebKit.WebContent; sleep 1; done
  for away in 1 1 1 6; do watch "its disk was away for $away s" $((away + 7)) pull "$away"; macos; done; now
done
ctl apply --item "$red" >/dev/null; sleep 1; stop; hdiutil detach -quiet -force "$v"; rm -f "$d"
logs 14m 40 | grep -v 'are unavailable' | cut -c1-240
