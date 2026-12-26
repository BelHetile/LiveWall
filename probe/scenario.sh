#!/bin/bash
set -u
root="$PWD"
out="$root/out"
mkdir -p "$out" "$root/run" "$root/run/engine/assets/shaders" "$root/run/engine/assets/materials/util"
: > "$root/run/engine/assets/shaders/common.h"
: > "$root/run/engine/assets/materials/util/white.tex"
shot() { screencapture -x "$out/$1.png" && sips -Z 1100 "$out/$1.png" >/dev/null 2>&1; }
quick() { screencapture -x "$out/$1.png"; }
bundle() {
  mkdir -p "run/$1.app/Contents/MacOS"
  cat > "run/$1.app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>io.github.belhetile.probe.$1</string><key>CFBundleExecutable</key><string>$1</string><key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/><key>NSAudioCaptureUsageDescription</key><string>Probe</string></dict></plist>
PLIST
}
front() { osascript -e 'tell application "System Events" to get name of first process whose frontmost is true'; }
conceal() { osascript -e 'tell application "System Events" to set visible of process "LiveWall" to false' >/dev/null || true; sleep 1; }
webs() { ps -Ao rss,comm | grep "WebKit.WebContent" | grep -v grep | awk '{print $1}' | tr '\n' ' '; echo "web processes"; }

echo "=== tools"
swiftc -O probe/mouse.swift -o out/mouse
bundle Overlay
swiftc -O probe/overlay.swift -o run/Overlay.app/Contents/MacOS/Overlay && codesign --force --sign - run/Overlay.app
screencapture -x -R0,0,640,360 probe/clock/preview.png
mkdir -p run/photos; for n in 1 2 3; do cp probe/clock/preview.png "run/photos/photo $n.png"; done; echo notes > run/photos/notes.txt

echo "=== LiveWall as an app"
app="$root/run/LiveWall.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/debug/LiveWall target/debug/lwctl "$app/Contents/MacOS/"
cp resources/Info.plist "$app/Contents/Info.plist"
cp -R resources/en.lproj resources/ru.lproj "$app/Contents/Resources/"
iconutil -c icns resources/AppIcon.iconset -o "$app/Contents/Resources/AppIcon.icns"
codesign --force --sign - "$app/Contents/MacOS/lwctl"; codesign --force --sign - "$app"
export LIVEWALL_SOCKET=/tmp/lw-probe.sock
data="$root/run/data"
ctl() { "$app/Contents/MacOS/lwctl" --json "$@"; }
start() { rm -f "$LIVEWALL_SOCKET"; open -n --stderr "$out/livewall-$1.txt" --env RUST_BACKTRACE=1 --env LIVEWALL_DATA_DIR="$data" --env LIVEWALL_SOCKET="$LIVEWALL_SOCKET" "${@:2}" "$app"; for _ in $(seq 40); do ctl status >/dev/null 2>&1 && return; sleep 0.5; done; echo "LiveWall did not start"; }
stop() { ctl quit >/dev/null 2>&1; sleep 3; pkill -x LiveWall; sleep 1; }
of() { sed -E 's/.*"id":"([^"]+)".*/\1/'; }

echo "=== fixtures"
brew install ffmpeg >/dev/null 2>&1; which ffmpeg && bash scripts/fixtures.sh > run/fixtures.txt 2>&1; tail -1 run/fixtures.txt
source probe/compare.sh

echo "=== a page in a private folder, its files, a link"
start private --env LIVEWALL_TEST_UNLOCKED=1
ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
ctl library add "$root/probe/clock" >/dev/null; page=$(ctl library list | tr '{' '\n' | grep '"kind":"web"' | of)
ctl apply --item "$page" --target default >/dev/null; sleep 5; conceal
ctl set-property "$page" photo "$root/run/photos/photo 2.png" >/dev/null; sleep 1
where() { echo "public: $(ls "$data/Wallpapers" | tr '\n' ' ') private: $(ls "$data/private/Wallpapers" | tr '\n' ' ')"; }
folder=$(ctl folder create Vault | of)
ctl library move "$page" --folder "$folder"; ctl folder lock "$folder" --locked true; sleep 6
where; shot private-1; ctl windows; ctl library list | head -c 300; echo
stop; start unlocked --env LIVEWALL_TEST_UNLOCKED=1; locked() { echo "$1: $(ctl status | grep -o '"locked":[a-z]*')"; }; locked "at once"; sleep 5; locked "after 5 s"; conceal; locked hidden; shot private-2; grep -E "locking|livewall::" "$out/livewall-unlocked.txt" | grep -v force_capture | head -24
ctl library move "$page"; sleep 6; where; shot private-3; ctl windows
ctl set-property "$page" photo >/dev/null; sleep 1; echo "files left after a reset: $(find "$data" -path '*livewall-files*' -type f | wc -l)"
out/mouse 0.045 0.508 0.045 0.508; sleep 5; echo "front after a click on a link: $(front)"
osascript -e 'tell application "Safari" to quit' >/dev/null 2>&1; sleep 1
ctl library remove "$page"; sleep 6; echo "left after removal: $(find "$data" -iname "*$page*"; find ~/Library/WebKit -maxdepth 4 -iname "*$page*" 2>/dev/null)"
stop
source probe/spaces.sh
kept="$data"; source probe/sound.sh; data="$kept"
echo "=== log"
log show --last 20m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | grep -v "takeover settled" | tail -30
ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i -E 'livewall|probe|web' || true
echo "=== end-to-end tests of the project"
for suite in e2e_ipc e2e_hotkeys e2e_desktop e2e_media; do echo "--- $suite"; LW_E2E=1 perl -e 'alarm shift; exec @ARGV' 600 cargo test --locked -p livewall --test $suite 2>&1 | tail -25; done
