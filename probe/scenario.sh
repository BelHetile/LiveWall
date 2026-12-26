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
brew install ffmpeg yt-dlp deno >/dev/null 2>&1; which ffmpeg && bash scripts/fixtures.sh > run/fixtures.txt 2>&1; tail -1 run/fixtures.txt
mkdir -p run/pics; cp probe/clock/preview.png run/pics/1.png
pid() { pgrep -x LiveWall | head -1; }
kinds() { ctl library list | tr '{' '\n' | grep "\"kind\":\"$1\"" | of; }
kept="$data"; source probe/leaks.sh; source probe/sound.sh; source probe/bench.sh; data="$kept"
echo "=== log"
log show --last 30m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | grep -v "takeover settled" | tail -40
ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i -E 'livewall|probe|web' || true
echo "=== end-to-end tests of the project"
for suite in e2e_ipc e2e_hotkeys e2e_desktop e2e_media; do echo "--- $suite"; LW_E2E=1 perl -e 'alarm shift; exec @ARGV' 600 cargo test --locked -p livewall --test $suite 2>&1 | tail -12; done
