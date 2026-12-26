#!/bin/bash
# Sourced by scenario.sh: the same steps in the version before the review and in the new one.
pid() { pgrep -x LiveWall | head -1; }
seconds() { for one in $1; do ps -o cputime= -p "$one" 2>/dev/null; done | awk '{ n=split($1, p, ":"); s=0; for (i=1;i<=n;i++) s=s*60+p[i]; total+=s } END { printf "%.2f", total }'; }
less() { echo "$1 $2" | awk '{ printf "%.2f", $1 - $2 }'; }
decoders() { pgrep -f VTDecoderXPCService | tr '\n' ' '; }
busy() {
  local a c; a=$(seconds "$(pid)"); c=$(seconds "$(decoders)"); sleep 10
  echo "$1: LiveWall $(less "$(seconds "$(pid)")" "$a") s, decoder $(less "$(seconds "$(decoders)")" "$c") s of 10 s"
}
kinds() { ctl library list | tr '{' '\n' | grep "\"kind\":\"$1\"" | of; }
press() { osascript -e "tell application \"System Events\" to $1" >/dev/null 2>&1; }
raise() { press 'set frontmost of process "LiveWall" to true'; sleep 1; }

titled() { ctl library list | python3 -c 'import json, sys; print(next((str(item[sys.argv[2]]) for item in json.load(sys.stdin)["data"]["items"] if item["title"] == sys.argv[1]), ""))' "$1" "${2:-id}"; }
seam() {
  run/flash 2.5 > run/flash.txt & local eye=$!; sleep 0.5; ctl apply --item "$2" --target default "${@:3}" >/dev/null; wait $eye
  echo "$1: $(cat run/flash.txt)"; sleep 1
}

many() {
  start "$name-many"
  ctl settings set '{"optimize_on_import":false}' >/dev/null
  ctl library add "$root"/run/many/*.png >/dev/null; sleep 6
  for state in open closed; do
    [ $state = closed ] && { raise; press 'keystroke "w" using command down'; sleep 2; }
    local a; a=$(seconds "$(pid)"); for _ in $(seq 100); do ctl toggle-pause >/dev/null; done; sleep 2
    echo "100 pauses, library of $(kinds image | wc -l | tr -d ' ') $state: $(less "$(seconds "$(pid)")" "$a") s"
  done
  stop
}

compare() {
  name="$1"; app="$2"; data="$root/run/data-$1"; rm -rf "$data"
  echo "=== $name version"
  if [ "$name" = old ]; then many; return; fi
  start "$name-first"
  ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false}}' >/dev/null
  ctl library add "$root"/run/pics/*.png >/dev/null
  local ids; ids=$(kinds image)
  echo "random among 8: $(for _ in $(seq 16); do one=$(ctl random | sed -E 's/.*"item":"([^"]+)".*/\1/'); echo "$ids" | grep -n "$one" | cut -d: -f1; done | tr '\n' ' ')"
  ctl library add "$root/target/fixtures/clip-h264-720p60.mp4" >/dev/null
  local video picture; video=$(kinds video | head -1); picture=$(echo "$ids" | head -1)
  ctl apply --item "$video" --target default >/dev/null; sleep 3
  ctl set-item "$video" --speed 2 >/dev/null; sleep 1
  echo "speed 2 asked for, the video plays at $(ctl current | sed -E 's/.*"rate":([0-9.]+).*/\1/')"
  ctl settings set '{"optimize_on_import":true}' >/dev/null
  ctl library add "$root/run/fast.gif" >/dev/null; sleep 8
  echo "20 frames of a GIF, 2 s in a browser: $(titled fast duration) s as a $(titled fast kind)"
  ctl library add "$root/run/huge.png" >/dev/null; huge=$(titled huge)
  ctl apply --item "$huge" --target default >/dev/null; sleep 4; conceal; shot "$name-huge"; echo "memory with a 20000 pixels wide picture: $(ps -o rss= -p "$(pid)") KB"
  ctl apply --item "$picture" --target default >/dev/null; sleep 1
  echo "the system asks to quit: $(osascript -e "tell application \"$app\" to quit" 2>&1)"; sleep 4
  echo "still running: $(pid)"; stop

  start "$name-seams"
  ctl settings set '{"optimize_on_import":false,"scenes":{"listen":false}}' >/dev/null
  ctl library add "$root/run/blue.mp4" "$root/run/gold.mp4" "$root/run/green.png" >/dev/null
  local blue gold green; blue=$(titled blue); gold=$(titled gold); green=$(titled green)
  ctl apply --item "$green" --target default -t none >/dev/null; sleep 3; conceal
  for _ in 1 2 3; do
    seam "picture to video, at once" "$blue" -t none
    seam "video to video, at once" "$gold" -t none
    seam "video to video, sweep of 0.3 s" "$blue" -t left --duration 0.3
    seam "video to picture, at once" "$green" -t none
  done
  ctl pause >/dev/null; seam "paused, picture to video" "$gold" -t none; ctl resume >/dev/null
  stop
  start "$name-preview" --env LW_UI_SELECT=clip-h264-720p60; sleep 4
  shot "$name-library"; busy "preview in an open library"
  raise; press 'keystroke "w" using command down'; sleep 2; shot "$name-closed"; busy "preview in a closed library"
  stop

  start "$name-style" --env LW_UI_SETTINGS=1; sleep 3; raise
  case $(sw_vers -productVersion) in 15*) out/mouse 0.317 0.670 0.317 0.670;; *) out/mouse 0.319 0.692 0.319 0.692;; esac >/dev/null
  sleep 2; shot "$name-style"; press 'keystroke "a" using command down'; press 'key code 51'; press 'key code 36'; sleep 4
  shot "$name-nameless"; echo "after saving a style without a name LiveWall runs: $([ -n "$(pid)" ] && echo yes || echo no)"
  stop

  many

  start "$name-reopened"; sleep 3; shot "$name-reopened-1"
  raise; press 'keystroke "w" using command down'; sleep 2
  ctl library rename "$(titled 1)" --title "Renamed while hidden" >/dev/null; ctl library remove "$(titled 2)" >/dev/null; ctl apply --item "$(titled 3)" --target default >/dev/null; sleep 2
  open "$app"; sleep 3; shot "$name-reopened-2"
  ctl library rename "$(titled 3)" --title "Renamed in view" >/dev/null; ctl apply --item "$(titled 4)" --target default >/dev/null; sleep 2; shot "$name-reopened-3"
  stop
}

mkdir -p run/pics run/many
for n in 1 2 3 4 5 6 7 8; do cp probe/clock/preview.png "run/pics/$n.png"; done
for n in $(seq 140); do cp probe/clock/preview.png "run/many/m$n.png"; done
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=320x240:rate=100 -frames:v 20 -loop 0 run/fast.gif
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=20000x2400:rate=1 -frames:v 1 run/huge.png
swiftc -O probe/flash.swift -o run/flash
solid() { ffmpeg -y -loglevel error -f lavfi -i "color=c=$1:size=1280x720:rate=30" "${@:2}"; }
solid 0x2060e0 -t 4 -c:v libx264 -pix_fmt yuv420p run/blue.mp4; solid 0xe0a020 -t 4 -c:v libx264 -pix_fmt yuv420p run/gold.mp4; solid 0x20c040 -frames:v 1 run/green.png
new="$app"; kept="$data"
git fetch -q --depth 1 origin 4195c2769401072ccc664ac092aca21f5d85f87d && git worktree add -q --detach run/old 4195c2769401072ccc664ac092aca21f5d85f87d
(cd run/old && CARGO_TARGET_DIR="$root/target/old" cargo build --locked --features livewall/test-support --bin LiveWall --bin lwctl 2>&1 | tail -1)
mkdir -p run/before; cp -R "$new" run/before/LiveWall.app
cp target/old/debug/LiveWall target/old/debug/lwctl run/before/LiveWall.app/Contents/MacOS/
codesign --force --sign - run/before/LiveWall.app/Contents/MacOS/lwctl; codesign --force --sign - run/before/LiveWall.app
compare old "$root/run/before/LiveWall.app"
compare new "$new"
app="$new"; data="$kept"