#!/bin/bash
# What is left of a wallpaper that is not a picture file, the moving ones of macOS above all, after LiveWall has set a
# picture over it and given it back.
set -u
root="$PWD"; out="$root/out"; run="$root/run"; mkdir -p "$out" "$run"
folder="$HOME/Library/Application Support/com.apple.wallpaper/Store"; store="$folder/Index.plist"
origin() { "$run/origin" "$@" 2>&1; }
show() { echo "[$1]"; python3 probe/store.py; origin get | sed 's/^/  /' | cut -c1-600; }
shot() { screencapture -x "$out/origin-$1.png" && sips -Z 700 "$out/origin-$1.png" >/dev/null 2>&1; }
again() { killall WallpaperAgent; sleep 5; }
sw_vers | tr '\n' ' '; echo
swiftc -O probe/origin.swift -o "$run/origin" 2>&1 | grep error
green="$run/origin-green.png"; origin png "$green"
osascript -e 'tell application "System Events" to set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null 2>&1
echo "agents: $(pgrep -fl -i wallpaper | cut -c1-160 | tr '\n' ';')"
show "as this Mac is"; shot 1-before
cp "$store" "$run/store-first.plist" 2>/dev/null

echo; echo "################ a Mac nobody has changed"
rm -f "$store"; again; show "new"; shot 2-new
[ -e "$store" ] && cp "$store" "$run/store-new.plist"
origin save "$run/new.plist"; origin set "$green"; sleep 2; show "a picture over it"; shot 3-over
origin load "$run/new.plist"; sleep 2; show "given back as LiveWall does"; shot 4-back
origin set "$green"; sleep 2; origin empty; sleep 2; show "an empty dictionary"
origin set "$green"; sleep 2; (origin null); sleep 2; show "no dictionary"
origin set "$green"; sleep 2
if [ -e "$run/store-new.plist" ]; then cp "$run/store-new.plist" "$store"; else rm -f "$store"; fi; again; show "the store put back, the agent started again"; shot 5-store

echo; echo "################ a moving wallpaper of macOS"
entries="/Library/Application Support/com.apple.idleassetsd/Customer/entries.json"
asset=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["assets"][0]["id"])' "$entries" 2>/dev/null || echo 4C108785-A7BA-422E-9C79-B0129F1D5550)
echo "asset $asset; $(ls -la "$entries" 2>&1 | cut -c1-160)"
python3 probe/store.py aerial "$asset"; again; show "chosen"; shot 6-aerial
cp "$store" "$run/store-aerial.plist"
origin save "$run/aerial.plist"; origin set "$green"; sleep 2; show "a picture over it"; shot 7-over
origin load "$run/aerial.plist"; sleep 2; show "given back as LiveWall does"; shot 8-back
origin set "$green"; sleep 2; cp "$run/store-aerial.plist" "$store"; again; show "the store put back, the agent started again"; shot 9-store
origin set "$green"; sleep 2; cp "$run/store-aerial.plist" "$store"; launchctl kickstart -k "gui/$(id -u)/com.apple.wallpaper.agent"; echo "kickstart $?"; sleep 5; show "the same with kickstart"

echo; echo "################ a picture that changes with the time of day"
dynamic=$(ls /System/Library/Desktop\ Pictures/*.heic 2>/dev/null | head -1); echo "$dynamic"
if [ -n "$dynamic" ]; then
  osascript -e "tell application \"System Events\" to set picture of every desktop to \"$dynamic\""; sleep 2; show "chosen"
  origin save "$run/dynamic.plist"; origin set "$green"; sleep 2; origin load "$run/dynamic.plist"; sleep 2; show "given back as LiveWall does"
fi

echo; echo "################ the end"
[ -e "$run/store-first.plist" ] && cp "$run/store-first.plist" "$store"; again; show "as at the beginning"
log show --last 10m --style compact --predicate 'process == "WallpaperAgent" AND messageType == error' 2>/dev/null | tail -12 | cut -c1-240
