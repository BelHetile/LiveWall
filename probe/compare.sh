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

compare() {
  local name="$1"; app="$2"; data="$root/run/data-$1"; rm -rf "$data"
  echo "=== $name version"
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
  echo "20 frames of a GIF, 2 s in a browser: $(ctl library list | tr '{' '\n' | grep '"title":"fast"' | grep -o '"duration":[0-9.]*\|"kind":"[a-z]*"\|"optimized":[a-z]*' | tr '\n' ' ')"
  ctl library add "$root/run/huge.png" >/dev/null; huge=$(ctl library list | tr '{' '\n' | grep '"title":"huge"' | of)
  ctl apply --item "$huge" --target default >/dev/null; sleep 4; conceal; shot "$name-huge"; echo "memory with a 20000 pixels wide picture: $(ps -o rss= -p "$(pid)") KB"
  ctl apply --item "$picture" --target default >/dev/null; sleep 1
  echo "the system asks to quit: $(osascript -e "tell application \"$app\" to quit" 2>&1)"; sleep 4
  echo "still running: $(pid)"; stop

  start "$name-preview" --env LW_UI_SELECT=clip-h264-720p60; sleep 4
  shot "$name-library"; busy "preview in an open library"
  raise; press 'keystroke "w" using command down'; sleep 2; shot "$name-closed"; busy "preview in a closed library"
  stop

  start "$name-style" --env LW_UI_SETTINGS=1; sleep 3; raise
  osascript probe/press.applescript "Save as Style…" > "$out/$name-press.txt" 2>&1 &
  sleep 10; shot "$name-style"; press 'keystroke "a" using command down'; press 'key code 51'; press 'key code 36'; sleep 4
  shot "$name-nameless"; echo "after saving a style without a name LiveWall runs: $([ -n "$(pid)" ] && echo yes || echo no)"; kill %1 2>/dev/null
  stop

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

mkdir -p run/pics run/many
for n in 1 2 3 4 5 6 7 8; do cp probe/clock/preview.png "run/pics/$n.png"; done
for n in $(seq 140); do cp probe/clock/preview.png "run/many/m$n.png"; done
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=320x240:rate=100 -frames:v 20 -loop 0 run/fast.gif
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=20000x2400:rate=1 -frames:v 1 run/huge.png
new="$app"; kept="$data"
git fetch -q --depth 1 origin 4195c2769401072ccc664ac092aca21f5d85f87d && git worktree add -q --detach run/old 4195c2769401072ccc664ac092aca21f5d85f87d
(cd run/old && CARGO_TARGET_DIR="$root/target/old" cargo build --locked --features livewall/test-support --bin LiveWall --bin lwctl 2>&1 | tail -1)
mkdir -p run/before; cp -R "$new" run/before/LiveWall.app
cp target/old/debug/LiveWall target/old/debug/lwctl run/before/LiveWall.app/Contents/MacOS/
codesign --force --sign - run/before/LiveWall.app/Contents/MacOS/lwctl; codesign --force --sign - run/before/LiveWall.app
compare old "$root/run/before/LiveWall.app"
compare new "$new"
app="$new"; data="$kept"