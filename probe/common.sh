#!/bin/bash
# Sourced by the other scripts: the app as a user has it, in Applications and with its own data folder.
set -u
root="$PWD"; out="$root/out"; run="$root/run"; mkdir -p "$out" "$run"
support="$HOME/Library/Application Support/LiveWall"
app=/Applications/LiveWall.app
ctl() { perl -e 'alarm shift; exec @ARGV' 30 "$app/Contents/MacOS/lwctl" --json "$@" 2>&1; }
shot() { screencapture -x "$out/$1.png" && sips -Z 1000 "$out/$1.png" >/dev/null 2>&1; }
press() { osascript -e "tell application \"System Events\" to $1" 2>&1; }
pid() { pgrep -x LiveWall | head -1; }
conceal() { press 'set visible of process "LiveWall" to false' >/dev/null; sleep 1; }
look() { "$run/look"; }
turn() { osascript -e "tell application \"System Events\" to key code $1 using control down"; sleep "$2"; }
pictures() { osascript -e 'tell application "System Events" to get picture of every desktop' 2>&1; }
json() { python3 -c 'import json, sys
try:
    data = json.load(sys.stdin)["data"]
except Exception as error:
    print("no data:", error); sys.exit()
print(eval(sys.argv[1]))' "$1"; }
titled() { ctl library list | json "next((i['id'] for i in data['items'] if i['title'] == '$1'), '')"; }
windows() { ctl windows | json "' '.join('[%s%s%s %s]' % ((w.get('display') or '')[:4], (w['space'] or 'unnamed')[:5], ' active' if w['active'] else '', str(w['item'])[:8]) for w in data['windows']) or 'none'"; }
now() { ctl current | json "'%s, ready %s, windows %s' % (data.get('title'), data.get('ready'), data.get('surfaces'))"; }
stop() {
  ctl quit >/dev/null; for _ in $(seq 24); do pgrep -x LiveWall >/dev/null || return; sleep 0.5; done
  echo "LiveWall did not quit in 12 s"; pkill -9 -x LiveWall; sleep 1
}
start() {
  open "$app"; for _ in $(seq 60); do ctl status >/dev/null && return; sleep 0.5; done
  echo "LiveWall did not start: $(ctl status | head -c 300)"
}
use() { pgrep -x LiveWall >/dev/null && stop; rm -rf "$app"; ditto "$run/$1/LiveWall.app" "$app"; echo "installed $(defaults read "$app/Contents/Info" CFBundleShortVersionString)"; }
fresh() { rm -rf "$support" "$HOME/Library/Caches/io.github.belhetile.livewall"; defaults delete io.github.belhetile.livewall >/dev/null 2>&1; }
seconds() { for one in $1; do ps -o cputime= -p "$one" 2>/dev/null; done | awk '{ n=split($1, p, ":"); s=0; for (i=1;i<=n;i++) s=s*60+p[i]; total+=s } END { printf "%.2f", total }'; }
less() { echo "$1 $2" | awk '{ printf "%.2f", $1 - $2 }'; }
seam() { "$run/flash" 3 > "$run/flash.txt" & local eye=$!; sleep 0.5; "${@:2}" >/dev/null; wait $eye; echo "$1: $(cut -c1-420 "$run/flash.txt")"; sleep 1; }
add_space() {
  osascript <<'AS'
do shell script "open -b com.apple.exposelauncher"
delay 2
tell application "System Events" to tell process "Dock"
  set found to "nothing"
  try
    click button 1 of group "Spaces Bar" of group 1 of group "Mission Control"
    set found to "added"
  on error one
    set found to "not added: " & one
  end try
end tell
delay 1
tell application "System Events" to key code 53
return found
AS
}
prepare() {
  [ -e "$run/ready" ] && return
  echo "=== tools and fixtures"
  for one in flash look post facts; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep error; done
  clang -fobjc-arc -framework AppKit -framework CoreGraphics -framework Foundation probe/second.m -o "$run/second" 2>&1 | grep error
  command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
  solid() { ffmpeg -y -loglevel error -f lavfi -i "color=c=$1:size=$2:rate=30" "${@:3}"; }
  solid 0x20c040 1920x1200 -frames:v 1 "$run/green.png"; solid 0xc02020 1920x1200 -frames:v 1 "$run/red.png"
  solid 0x2060e0 1280x720 -t 6 -c:v libx264 -pix_fmt yuv420p "$run/blue.mp4"; solid 0xe0a020 1280x720 -t 6 -c:v libx264 -pix_fmt yuv420p "$run/gold.mp4"
  # The brightness of this one tells how far it has played: black at the start, white after 100 s.
  ffmpeg -y -loglevel error -f lavfi -i "color=c=white:size=1280x720:rate=30" -vf "fade=t=in:st=0:d=100" -t 100 -c:v libx264 -pix_fmt yuv420p "$run/clock.mp4"
  ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1920x1080:rate=60 -t 8 -c:v libx264 -b:v 8000k -pix_fmt yuv420p "$run/busy.mp4"
  ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=800x500:rate=20 -frames:v 40 -loop 0 "$run/anim.gif"
  cp "$run/green.png" probe/clock/preview.png
  mkdir -p "$run/old" "$run/new"
  gh release download v2.3.0 -p LiveWall-macOS.zip -D "$run" --clobber && ditto -x -k "$run/LiveWall-macOS.zip" "$run/old"
  gh run download 52766613132 -n app-new -D app-new && ditto -x -k app-new/LiveWall-macOS.zip "$run/new"; touch "$run/ready"
  ls "$run" "$run/old" "$run/new" | tr '\n' ' '; echo
}
logs() { log show --last "$1" --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | tail -"$2"; ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i livewall; }
