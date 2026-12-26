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
swiftc -O probe/flash.swift -o run/flash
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

echo "=== settings"
for way in "" 4 5; do for tab in 1 2; do start "settings-$way-$tab" --env LW_UI_SETTINGS=$tab --env LW_PROBE_FIX=$way; sleep 4; shot "settings-$way-$tab"; stop; cat "$out/livewall-settings-$way-$tab.txt"; done; done
for way in 4 5; do start "scrolled-$way" --env LW_UI_SETTINGS=2 --env LW_PROBE_FIX=$way --env LW_PROBE_SCROLL=1; sleep 4; shot "scrolled-$way"; stop; cat "$out/livewall-scrolled-$way.txt"; done

echo "=== flashes"
for split in 0 1; do
  if [ $split = 1 ]; then start "flash-$split" --env LIVEWALL_TEST_UNLOCKED=1 --env LW_PROBE_SPLIT=1; else start "flash-$split" --env LIVEWALL_TEST_UNLOCKED=1; fi
  ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
  ctl workshop files --folder "$root/run/engine" >/dev/null
  if [ $split = 0 ]; then
    scene=$(ctl library add "$root/probe/drag" | of)
    ctl library add "$root/probe/clock" >/dev/null; page=$(ctl library list | tr '{' '\n' | grep '"kind":"web"' | of)
  fi
  ctl apply --item "$scene" --target default >/dev/null; sleep 4; conceal
  for round in 1 2 3 4 5; do
    run/flash 4.5 > run/flash.txt & sleep 0.4; ctl apply --item "$page" --target default -t left --duration 1 >/dev/null; wait; echo "split $split to page  $(cat run/flash.txt)"
    run/flash 3.5 > run/flash.txt & sleep 0.4; ctl apply --item "$scene" --target default -t left --duration 1 >/dev/null; wait; echo "split $split to scene $(cat run/flash.txt)"
  done
  [ $split = 0 ] && stop
done
stop

echo "=== a page in a private folder, its files, a link"
start private --env LIVEWALL_TEST_UNLOCKED=1
ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
ctl apply --item "$page" --target default >/dev/null; sleep 4; conceal
ctl set-property "$page" photo "$root/run/photos/photo 1.png" >/dev/null; sleep 1; ctl set-property "$page" photo "$root/run/photos/photo 2.png" >/dev/null; sleep 1
find "$data" -path '*livewall-files*' -type f
folder=$(ctl folder create Vault | of); ctl folder lock "$folder" --locked true
ctl library move "$page" --folder "$folder"; sleep 5
echo "public: $(ls "$data/Wallpapers") private: $(ls "$data/private/Wallpapers")"; shot private-1; ctl windows
ctl library move "$page"; sleep 5; echo "public: $(ls "$data/Wallpapers") private: $(ls "$data/private/Wallpapers")"; shot private-2
ctl set-property "$page" photo; sleep 1; echo "left after a reset:"; find "$data" -path '*livewall-files*'
out/mouse 0.045 0.508 0.045 0.508; sleep 5; echo "front after a click on a link: $(front)"; shot link
osascript -e 'tell application "Safari" to quit' >/dev/null 2>&1; sleep 1
ctl library remove "$page"; sleep 6; echo "left after removal:"; find "$data" -iname "*$page*"; find ~/Library/WebKit -maxdepth 4 -iname "*$page*" 2>/dev/null
ctl library add "$root/probe/clock" >/dev/null
stop
start inspector --env LW_UI_SELECT="Probe Page"; sleep 3
osascript -e 'tell application "System Events" to tell process "LiveWall" to set position of window 1 to {-330, 30}'; sleep 1; shot inspector
stop
source probe/spaces.sh
echo "=== log"
log show --last 20m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | grep -v "takeover settled" | tail -30
ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i -E 'livewall|probe|web' || true