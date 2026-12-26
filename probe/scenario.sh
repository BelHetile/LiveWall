#!/bin/bash
set -u
root="$PWD"
out="$root/out"
mkdir -p "$out" "$root/run/engine/assets/shaders" "$root/run/engine/assets/materials/util"
: > "$root/run/engine/assets/shaders/common.h"
: > "$root/run/engine/assets/materials/util/white.tex"
shot() { screencapture -x "$out/$1.png" && sips -Z 1400 "$out/$1.png" >/dev/null 2>&1; }
bundle() { # name, executable, extra keys
  mkdir -p "run/$1.app/Contents/MacOS"
  cat > "run/$1.app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleIdentifier</key><string>io.github.belhetile.probe.$1</string><key>CFBundleExecutable</key><string>$1</string><key>CFBundlePackageType</key><string>APPL</string><key>LSUIElement</key><true/><key>NSAudioCaptureUsageDescription</key><string>Probe</string></dict></plist>
PLIST
}

echo "=== tools"
swiftc -O probe/mouse.swift -o out/mouse
for name in Watch Overlay Web; do bundle $name; done
swiftc -O probe/watch.swift -o run/Watch.app/Contents/MacOS/Watch && codesign --force --sign - run/Watch.app
swiftc -O probe/overlay.swift -o run/Overlay.app/Contents/MacOS/Overlay && codesign --force --sign - run/Overlay.app
swiftc -O -D CAPTURE probe/web.swift -o run/Web.app/Contents/MacOS/Web || swiftc -O probe/web.swift -o run/Web.app/Contents/MacOS/Web
codesign --force --sign - run/Web.app
screencapture -x -R0,0,64,64 probe/page/pic.png; ls -l probe/page
screencapture -x -V 2 probe/page/film.mov; ls -l probe/page

echo "=== web"
: > "$out/web.txt"
open -n --stderr "$out/web-errors.txt" --env OUT="$out" --env PAGE="$root/probe/page" --env SHIM="$root/crates/scene/src/page/shim.js" run/Web.app
for name in shown moved; do
  for _ in $(seq 60); do grep -q "MEET $name" "$out/web.txt" && break; sleep 0.5; done
  sleep 0.5; shot "web-screen-$name"; touch "$out/go-$name"
done
for _ in $(seq 60); do grep -q -E "^(done|took)" "$out/web.txt" && break; sleep 0.5; done
rm -f "$out"/go-*
cat "$out/web.txt"

echo "=== an app without permissions"
: > "$out/watch.txt"
open -n --env OUT="$out/watch.txt" run/Watch.app
sleep 4
out/mouse 0.3 0.5 0.35 0.55
out/mouse 0.75 0.5 0.8 0.45
say "one two three four" 2>/dev/null || true
sleep 18
cat "$out/watch.txt" | head -60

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
osascript -e 'tell application "System Events" to set visible of process "LiveWall" to false' || true
sleep 1
shot drag-0
out/mouse 0.25 0.5 0.6 0.3
sleep 1
shot drag-1
open -n run/Overlay.app
sleep 2
out/mouse 0.6 0.3 0.3 0.6
sleep 1
shot drag-2
osascript -e 'tell application "System Events" to get name of first process whose frontmost is true' || true
stop
for way in 0 1 2; do for tab in 0 1 2 3; do start "settings-$way-$tab" --env LW_UI_SETTINGS=$tab --env LW_PROBE_FIX=$way; sleep 3; shot "settings-$way-$tab"; stop; done; done
log show --last 12m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | tail -30
ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i -E 'livewall|probe|web' || true