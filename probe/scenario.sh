#!/bin/bash
set -u
root="$PWD"
out="$root/out"
mkdir -p "$out" "$root/run/engine/assets/shaders" "$root/run/engine/assets/materials/util"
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

start web
ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
ctl workshop files --folder "$root/run/engine" >/dev/null
scene=$(ctl library add "$root/probe/drag" | of)
ctl library add "$root/probe/clock"; page=$(ctl library list | tr '{' '\n' | grep '"kind":"web"' | of)
echo "scene $scene page $page"
ls -R "$data" | head -40
ctl apply --item "$scene" --target default >/dev/null
sleep 5; conceal; shot app-0-scene
echo "--- the page comes with a wipe"
ctl apply --item "$page" --target default -t wipe --duration 3
for n in 1 2 3 4 5 6 7 8 9 10 11 12; do quick "wipe-$n"; sleep 0.35; done
sleep 4; shot app-1-page
ctl windows; ctl current; webs
echo "--- mouse: front is $(front)"
out/mouse 0.08 0.42 0.08 0.42
out/mouse 0.23 0.6 0.45 0.72
sleep 1; shot app-2-mouse; echo "front is $(front)"
echo "--- settings"
ctl properties "$page"
ctl set-property "$page" word '"Hello"'; ctl set-property "$page" size 44; ctl set-property "$page" tint '"0.4 0.1 0.3"'
ctl set-property "$page" photo "$root/run/photos/photo 1.png"; ctl set-property "$page" slides "$root/run/photos"; ctl set-property "$page" more true
sleep 3; shot app-3-settings; ctl properties "$page"
find "$data" -path '*livewall-files*'
echo "--- the picture of the desktop"
ctl desktop; still=$(find "$data" -name '*.png' -path '*tills*' | head -5); echo "$still"; n=0; for f in $still; do n=$((n+1)); cp "$f" "$out/still-$n.png"; sips -Z 1100 "$out/still-$n.png" >/dev/null 2>&1; done
echo "--- pause"
ctl pause >/dev/null; sleep 2; shot app-4-paused; sleep 2; shot app-5-paused; webs
ctl resume >/dev/null; sleep 2; shot app-6-resumed
echo "--- memory given back"
ctl settings set '{"stop_after_seconds":5}' >/dev/null; ctl pause >/dev/null; sleep 9; ctl windows; webs; shot app-7-unloaded
ctl resume >/dev/null; sleep 5; shot app-8-reopened; webs
echo "--- sound"
ctl settings set '{"scenes":{"listen":true}}' >/dev/null; say "one two three four five six" 2>/dev/null; sleep 2; shot app-9-sound
ctl settings set '{"scenes":{"listen":false}}' >/dev/null
echo "--- back to the scene with a fade, and the drag under a clear window"
ctl apply --item "$scene" --target default -t left --duration 2 >/dev/null
for n in 1 2 3 4 5; do quick "back-$n"; sleep 0.35; done
sleep 3; shot drag-0
out/mouse 0.12 0.55 0.25 0.75; sleep 1; shot drag-1
open -n run/Overlay.app; sleep 2
out/mouse 0.25 0.75 0.15 0.5; sleep 1; shot drag-2
echo "--- the page leaves the library"
ls "$data"/Wallpapers 2>/dev/null | head; ls ~/Library/WebKit 2>/dev/null; find ~/Library/WebKit -maxdepth 4 -iname "*$page*" 2>/dev/null
ctl library remove "$page"; sleep 6
find "$data" -iname "*$page*"; find ~/Library/WebKit -maxdepth 4 -iname "*$page*" 2>/dev/null; webs
ctl library add "$root/probe/clock" >/dev/null
stop
start inspector --env LW_UI_SELECT="Probe Page"; sleep 4; shot app-inspector
stop

echo "=== settings"
for way in 0 1 2 3; do for tab in 1 2; do start "settings-$way-$tab" --env LW_UI_SETTINGS=$tab --env LW_PROBE_FIX=$way; sleep 4; shot "settings-$way-$tab"; stop; cat "$out/livewall-settings-$way-$tab.txt"; done; done
for n in 1 2 3 4 5 6 7 8 9 10 11 12; do sips -Z 500 "$out/wipe-$n.png" >/dev/null 2>&1; done; for n in 1 2 3 4 5; do sips -Z 500 "$out/back-$n.png" >/dev/null 2>&1; done
echo "=== log"
log show --last 15m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | tail -40
ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i -E 'livewall|probe|web' || true