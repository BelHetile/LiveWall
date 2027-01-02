#!/bin/bash
# What is seen near the right edge of the screen while one kind of wallpaper follows another: at once it must be one change, with a
# sweep from the left one late change, with a fade the colors between them. Divided by 40: 4.0.0 red picture, 5.4.0 gold GIF,
# 0.2.5 blue video, 6.0.6 scene, 0.1.2 page. 0.0.0 black and 6.6.6 white belong to nothing.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/mean.swift -o "$run/mean" 2>&1 | grep error
sw_vers -productVersion
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
mkdir -p "$run/calm" "$run/scene" "$run/engine/assets/shaders" "$run/engine/assets/materials/util"; : > "$run/engine/assets/shaders/common.h"; : > "$run/engine/assets/materials/util/white.tex"
echo '{"title":"scene","type":"scene","file":"scene.json"}' > "$run/scene/project.json"
echo '{"general":{"clearcolor":"1 0 1","orthogonalprojection":{"width":1280,"height":720}},"objects":[]}' > "$run/scene/scene.json"
echo '<!doctype html><meta charset="utf-8"><style>*{margin:0}html{background:#103060}body{height:100vh}</style><body></body>' > "$run/calm/index.html"
echo '{"title":"calm","type":"web","file":"index.html","contentrating":"Everyone","general":{"properties":{}}}' > "$run/calm/project.json"
ffmpeg -y -loglevel error -f lavfi -i "color=c=0xe0a020:size=640x400:rate=10" -f lavfi -i "color=c=white:size=20x20:rate=10" -filter_complex "overlay=x='n*10':y=10" -frames:v 20 -loop 0 "$run/dot.gif"
ctl settings set "{\"optimize_on_import\":false,\"scenes\":{\"listen\":false,\"engine_folder\":\"$run/engine\"},\"muted\":true,\"open_library_at_launch\":false,\"pause_when_maximized\":false,\"pause_when_focused\":false,\"stop_after_seconds\":0}" | head -c 60; echo
ctl library add "$run/red.png" "$run/dot.gif" "$run/blue.mp4" "$run/scene" "$run/calm" | json "[(r['status'], r['title'], r['reason']) for r in data['results']]"; sleep 3
conceal
change() { ctl settings set "{\"transition\":$1}" >/dev/null; }
go() { ctl apply --item "$(titled "$1")" >/dev/null; }
watch() { "$run/flash" "$2" > "$run/flash.txt" & local eye=$!; sleep 0.5; "${@:3}" >/dev/null 2>&1; wait $eye; echo "$1: $(cut -c1-300 "$run/flash.txt")"; }
macos() { local one; one=$(pictures | tr ',' '\n' | head -1 | sed 's/^ *//'); echo "   the picture of macOS: $("$run/mean" "$one" 2>&1 | tail -1 | cut -c60-120)"; }
for how in '{"kind":"none"}' '{"kind":"left","duration":1.0}' '{"kind":"fade","duration":1.0}'; do
  echo "=== $how"; change "$how"
  for pair in red:dot dot:red red:blue blue:red red:scene scene:red red:calm calm:red blue:calm calm:blue scene:calm calm:scene dot:calm calm:dot blue:scene scene:blue; do
    from=${pair%:*}; to=${pair#*:}; go "$from"; sleep 3; watch "$from to $to" 4 go "$to"
  done
done
change '{"kind":"none"}'
echo "=== the picture of macOS"; for one in red dot blue scene calm; do go "$one"; sleep 3; echo "$one"; macos; done
echo "=== start"; for one in red dot blue scene calm; do go "$one"; sleep 3; for n in 1 2; do stop; watch "start with $one" 6 open "$app"; start; done; conceal; done
echo "=== its memory was released"; for one in dot blue scene calm; do go "$one"; sleep 3; ctl settings set '{"stop_after_seconds":5}' >/dev/null; ctl pause >/dev/null; sleep 9; watch "$one goes on" 4 ctl resume; ctl settings set '{"stop_after_seconds":0}' >/dev/null; done
echo "=== covered while it is chosen"
open -a TextEdit "$run/calm/project.json"; sleep 3; press 'tell process "TextEdit" to set {position, size} of window 1 to {{0, 0}, {3000, 2000}}' >/dev/null; sleep 1
for one in red blue scene calm dot; do go "$one"; sleep 4; echo "$one: $(now)"; macos; done
stop
logs 20m 40 | grep -v 'are unavailable' | cut -c1-240
