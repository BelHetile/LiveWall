#!/bin/bash
# The cost of the same work in the released version and in the new one.
source probe/common.sh
prepare
clock() { perl -MTime::HiRes=time -e 'printf "%.2f", time'; }
servers() { pgrep -x WindowServer; }
decoders() { pgrep -f 'VTDecoderXPCService' | tr '\n' ' '; }
pages() { pgrep -f 'com.apple.WebKit' | tr '\n' ' '; }
memory() { sudo footprint -p "$(pid)" 2>/dev/null | grep -m1 -oE 'Footprint: [0-9.]+ [KMG]B' || echo "Footprint: ?"; }
cost() {
  local a b c d; a=$(seconds "$(pid)"); b=$(seconds "$(servers)"); c=$(seconds "$(decoders)"); d=$(seconds "$(pages)"); sleep "$2"
  printf '%-34s LiveWall %6s  screen %6s  decoder %6s  pages %6s  of %s s; %s\n' "$1" "$(less "$(seconds "$(pid)")" "$a")" "$(less "$(seconds "$(servers)")" "$b")" "$(less "$(seconds "$(decoders)")" "$c")" "$(less "$(seconds "$(pages)")" "$d")" "$2" "$(memory)"
}
apply() { ctl apply --item "$1" --target default "${@:2}" >/dev/null; }
mkdir -p "$run/many"; for n in $(seq 100 599); do cp "$run/green.png" "$run/many/m$n.png"; done
measure() {
  v="$1"; echo; echo "################ $v"
  use "$v"; fresh; local t; t=$(clock); start; echo "first start: $(less "$(clock)" "$t") s"; sleep 6
  ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}' >/dev/null
  cost "library open, no wallpaper" 15; conceal; cost "library hidden, no wallpaper" 15
  ctl library add "$run"/{green,red}.png "$run"/{blue,gold,busy}.mp4 "$run/anim.gif" "$root/probe/clock" "$root/probe/drag" >/dev/null; sleep 5
  for one in green busy anim "Probe Page" Drag; do apply "$(titled "$one")"; sleep 8; cost "$one" 20; done
  apply "$(titled busy)"; sleep 4; ctl pause >/dev/null; sleep 2; cost "video, paused" 15; ctl resume >/dev/null; sleep 2
  add_space >/dev/null; sleep 2
  local a b c; a=$(seconds "$(pid)"); b=$(seconds "$(servers)"); c=$(seconds "$(decoders)")
  for _ in $(seq 15); do turn 124 1; turn 123 1; done
  echo "30 desktop switches with a video: LiveWall $(less "$(seconds "$(pid)")" "$a"), screen $(less "$(seconds "$(servers)")" "$b"), decoder $(less "$(seconds "$(decoders)")" "$c"); $(memory)"
  apply "$(titled "Probe Page")"; sleep 5; a=$(seconds "$(pid)"); b=$(seconds "$(pages)")
  for _ in $(seq 8); do turn 124 1; turn 123 1; done
  echo "16 desktop switches with a page: LiveWall $(less "$(seconds "$(pid)")" "$a"), pages $(less "$(seconds "$(pages)")" "$b"); $(memory)"
  local ids; ids=$(ctl library list | json "' '.join(i['id'] for i in data['items'])"); a=$(seconds "$(pid)"); echo "before 120 changes: $(memory)"
  for turn_ in $(seq 15); do for one in $ids; do ctl apply --item "$one" --target default -t fade --duration 0.2 >/dev/null; sleep 0.35; done; [ $((turn_ % 5)) = 0 ] && echo "  after $((turn_ * 8)): $(memory), LiveWall $(less "$(seconds "$(pid)")" "$a") s"; done
  apply "$(titled green)"; sleep 10; echo "settled on a picture: $(memory)"
  sudo leaks "$(pid)" 2>/dev/null | grep -E 'leaks for|total leaked' | head -2
  t=$(clock); for part in 1 2 3 4 5; do ctl library add "$run"/many/m$part*.png >/dev/null; done; for _ in $(seq 240); do [ "$(ctl library list | json "len(data['items'])")" -ge 508 ] 2>/dev/null && break; sleep 0.5; done; echo "500 pictures added in $(less "$(clock)" "$t") s; $(memory)"
  local one; one=$(titled busy); change() { a=$(seconds "$(pid)"); t=$(clock); for _ in $(seq 40); do ctl set-item "$one" --volume 0.5 >/dev/null; done; sleep 1; echo "40 small changes, $1: CPU $(less "$(seconds "$(pid)")" "$a") s, took $(less "$(clock)" "$t") s; $(memory)"; }; sleep 15; change "library of 508 hidden"
  open "$app"; sleep 8; change "library of 508 open"; a=$(seconds "$(pid)"); for _ in $(seq 60); do ctl toggle-pause >/dev/null; done; sleep 1; echo "60 pauses with the library of 508 open: $(less "$(seconds "$(pid)")" "$a") s; $(memory)"; shot "$v-library"
  cost "library of 508 open, a picture" 15
  stop; t=$(clock); start; echo "start with 508 wallpapers: $(less "$(clock)" "$t") s"; sleep 5; echo "$(memory)"; stop
}
for v in old fix3; do measure "$v"; done
logs 5m 3
