#!/bin/bash
set -u
root="$PWD"
out="$root/out"
mkdir -p "$out" "$root/run/engine/assets/shaders" "$root/run/engine/assets/materials/util"
: > "$root/run/engine/assets/shaders/common.h"
: > "$root/run/engine/assets/materials/util/white.tex"
swiftc -O probe/mouse.swift -o out/mouse
shot() { screencapture -x "$out/$1.png" && sips -Z 1400 "$out/$1.png" >/dev/null 2>&1; }

echo "=== an app without permissions"
mkdir -p run/Probe.app/Contents/MacOS
cat > run/Probe.app/Contents/Info.plist <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>io.github.belhetile.probe</string><key>CFBundleExecutable</key><string>Probe</string><key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/><key>NSAudioCaptureUsageDescription</key><string>Probe</string></dict></plist>
PLIST
swiftc -O probe/watch.swift -o run/Probe.app/Contents/MacOS/Probe && codesign --force --sign - run/Probe.app
: > "$out/watch.txt"
open -n --env OUT="$out/watch.txt" run/Probe.app
sleep 4
shot watch-0
out/mouse 0.3 0.5 0.35 0.55
out/mouse 0.75 0.5 0.8 0.45
say "one two three four" 2>/dev/null || true
sleep 18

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

start library
ctl workshop files --folder "$root/run/engine" >/dev/null
id=$(ctl library add "$root/probe/drag" | sed -E 's/.*"id":"([^"]+)".*/\1/')
ctl apply --item "$id" --target default
sleep 6
shot library
osascript -e 'tell application "System Events" to set visible of process "LiveWall" to false' || true
sleep 1
shot drag-before
out/mouse 0.25 0.5 0.6 0.3
sleep 1
shot drag-after
stop
for tab in 0 1 2 3 4; do start "settings-$tab" --env LW_UI_SETTINGS=$tab; sleep 3; shot "settings-$tab"; stop; done
start workshop
sleep 2
osascript -e 'tell application "System Events" to keystroke "b" using command down' || true
sleep 8
shot workshop
stop
log show --last 6m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | tail -30
ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i -E 'livewall|probe' || true