#!/bin/bash
# Whether a fade between two wallpapers that stand still is seen: in 2.3.0, in this version, and while something else moves on the
# screen. Divided by 40: 4.0.0 red picture, 0.4.1 green picture, 0.1.2 page.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
for one in stillfade ticker; do swiftc -O probe/$one.swift -o "$run/$one" 2>&1 | grep error; done
sw_vers -productVersion
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
echo "=== without the app"; "$run/stillfade"
mkdir -p "$run/calm"; echo '<!doctype html><meta charset="utf-8"><style>*{margin:0}html{background:#103060}body{height:100vh}</style><body></body>' > "$run/calm/index.html"
echo '{"title":"calm","type":"web","file":"index.html","contentrating":"Everyone","general":{"properties":{}}}' > "$run/calm/project.json"
watch() { "$run/flash" 3 > "$run/flash.txt" & local eye=$!; sleep 0.5; "${@:2}" >/dev/null 2>&1; wait $eye; echo "  $1: $(cut -c1-300 "$run/flash.txt")"; }
go() { ctl apply --item "$(titled "$1")"; }
for version in old fixed; do
  use $version; fresh; start; sleep 3
  ctl settings set '{"optimize_on_import":false,"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0}' | head -c 60; echo
  ctl library add "$run/red.png" "$run/green.png" "$run/calm" | json "[(r['status'], r['title'], r['reason']) for r in data['results']]"; sleep 3; conceal
  for how in '{"kind":"fade","duration":1.0}' '{"kind":"left","duration":1.0}'; do
    ctl settings set "{\"transition\":$how}" >/dev/null; echo "=== $version, $how"
    go red >/dev/null; sleep 4
    for n in 1 2 3; do watch "red to green" go green; sleep 2; watch "green to red" go red; sleep 2; done
    watch "red to calm" go calm; sleep 3; watch "calm to red" go red; sleep 2
    ("$run/ticker" 30 &) ; sleep 1; echo "  something else moves"
    for n in 1 2; do watch "red to green" go green; sleep 2; watch "green to red" go red; sleep 2; done; pkill -x ticker; sleep 1
  done
done
stop
