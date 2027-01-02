#!/bin/bash
# A page that needs almost four seconds, because a file of it never comes: what is seen until then when it is chosen and at the
# start. Divided by 40: 4.0.0 red picture, 0.1.2 page, 4.4.0 its preview. 0.0.0 black and 6.6.6 white belong to nothing.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/mean.swift -o "$run/mean" 2>&1 | grep error
sw_vers -productVersion
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0,"transition":{"kind":"none"}}' | head -c 60; echo
ffmpeg -y -loglevel error -f lavfi -i color=c=0xb0b010:size=320x200 -frames:v 1 "$run/yellow.png"
for name in slow slower never; do
  mkdir -p "$run/$name"
  case $name in slow) extra='<img src="http://10.255.255.1/none.png">';; slower) extra='<script>const end=Date.now()+7000; while(Date.now()<end);</script>';; never) extra='<script>for(;;);</script>';; esac
  printf '<!doctype html><meta charset="utf-8"><style>*{margin:0}html{background:#103060}</style><body>%s</body>' "$extra" > "$run/$name/index.html"
  cp "$run/yellow.png" "$run/$name/preview.png"
  printf '{"title":"%s","type":"web","file":"index.html","preview":"preview.png","contentrating":"Everyone","general":{"properties":{}}}' "$name" > "$run/$name/project.json"
done
ctl library add "$run/red.png" "$run/slow" "$run/slower" "$run/never" | json "[(r['status'], r['title'], r['reason']) for r in data['results']]"; sleep 3; conceal
watch() { "$run/flash" "$2" > "$run/flash.txt" & local eye=$!; sleep 0.5; "${@:3}" >/dev/null 2>&1; wait $eye; echo "$1: $(cut -c1-300 "$run/flash.txt")"; }
macos() { local one; one=$(pictures | tr ',' '\n' | head -1 | sed 's/^ *//'); echo "   the picture of macOS: $("$run/mean" "$one" 2>&1 | tail -1 | cut -c60-120)"; }
go() { ctl apply --item "$(titled "$1")" >/dev/null; }
for name in slow slower never; do
  for how in '{"kind":"none"}' '{"kind":"fade","duration":1.0}'; do
    ctl settings set "{\"transition\":$how}" >/dev/null; go red; sleep 2; watch "$how red to $name" 14 go "$name"; now; macos
  done
  for n in 1 2; do stop; watch "start with $name" 16 open "$app"; start; now; done; conceal
  watch "$name to red" 3 go red; now
done
stop
logs 12m 30 | grep -v 'are unavailable' | cut -c1-240
