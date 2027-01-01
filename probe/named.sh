#!/bin/bash
# What the picture every Mac comes with is for macOS once it was set by hand: the default again, or a file?
source probe/common.sh
prepare
for one in origin pics; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep error; done
store="$HOME/Library/Application Support/com.apple.wallpaper/Store/Index.plist"
mac=/System/Library/CoreServices/DefaultDesktop.heic
again() { killall WallpaperAgent; sleep 6; }
state() {
  sleep 3; echo; echo "[$1] screen $(look)"; shot "named-$2"
  "$run/origin" get 2>&1 | tr '\n' ' ' | sed -E 's/ +/ /g' | cut -c1-400; echo; python3 probe/store.py | sed -E 's/ +/ /g' | cut -c1-230
}
sw_vers | tr '\n' ' '; echo; cp "$store" "$run/store-first.plist"
ls -la $mac; real=$(perl -MCwd -e 'print Cwd::realpath($ARGV[0])' $mac); echo "really $real"; ls -la "$real"; sips -g pixelWidth -g pixelHeight "$real" 2>/dev/null | tail -2 | tr '\n' ' '; echo
ls /System/Library/Wallpapers /System/Library/Wallpapers/.default 2>/dev/null | head -20
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
"$run/origin" png "$run/plain.png"
echo; echo "=== nobody has changed it"
rm -f "$store"; again; state "new" new
"$run/origin" save "$run/new.plist"; cp "$store" "$run/store-new.plist"
echo; echo "=== a picture, then the one every Mac comes with"
"$run/origin" set "$run/plain.png"; state "a picture" plain
"$run/origin" set $mac; state "the default by its name" mac
"$run/origin" set "$run/plain.png"; sleep 2; "$run/origin" set "$real"; state "the default by its real file" real
echo; echo "=== a second desktop that nobody touches"
rm -f "$store"; again; echo "adding: $(add_space)"; sleep 2; "$run/facts" | grep -A4 '^display'
state "both new" two
"$run/origin" set "$run/plain.png"; state "a picture on the first" two-plain
other=$("$run/pics" last); echo "the other desktop: $other"
echo "asked there: $(SPACE="$other" "$run/origin" get | head -1 | cut -c1-200)"
SPACE="$other" "$run/origin" set "$run/plain.png"; state "a picture on both" two-both
SPACE="$other" "$run/origin" set $mac; state "the default on the other" two-mac
echo "asked there: $(SPACE="$other" "$run/origin" get | head -1 | cut -c1-200)"
"$run/origin" set $mac; state "the default on both" two-macs
again; state "and after its helper started again" two-again
cp "$run/store-first.plist" "$store"; again; echo "=== done"