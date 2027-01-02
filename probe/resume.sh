#!/bin/bash
# Whether a video goes on at the same moment after its memory was released and after its disk was away. The brightness of
# this one tells how far it has played: black at the start, white after 100 s. And when a page gives no picture of itself.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
sw_vers -productVersion
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"muted":true,"copy_added_files":false,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":5,"transition":{"kind":"none"}}' | head -c 60; echo
ffmpeg -y -loglevel error -f lavfi -i "color=black:size=640x360:rate=30:duration=100" -vf "geq=lum='16+219*T/100':cb=128:cr=128" -c:v libx264 -pix_fmt yuv420p "$run/clock.mp4"
d="$run/resume.dmg"; v=/Volumes/LWResume
hdiutil create -quiet -size 80m -fs APFS -volname LWResume "$d" && hdiutil attach -quiet -nobrowse "$d"; cp "$run/clock.mp4" "$v/away.mp4"; cp "$run/anim.gif" "$v/gif.gif"
ctl library add "$run/clock.mp4" "$v/away.mp4" "$v/gif.gif" | json "[(r['status'], r['title'], r['reason']) for r in data['results']]"; sleep 2; conceal
kinds() { ctl windows | json "'%s, %s' % ([n['kind'] for n in data['nodes']], [(w['ready'], w['rate']) for w in data['windows']])"; }
several() { for _ in $(seq "$1"); do echo "   $(look)  $(kinds)"; sleep "$2"; done; }
echo "=== memory released while it is paused"
ctl apply --item "$(titled clock)" >/dev/null; sleep 25; echo "after 25 s: $(look)"
ctl pause >/dev/null; sleep 1; echo "paused: $(look)  $(kinds)"; sleep 12; echo "released: $(look)  $(kinds)"
ctl resume >/dev/null; several 8 0.3; sleep 8; echo "some seconds later: $(look)  $(kinds)"
echo "=== its disk is away for a moment"
ctl apply --item "$(titled away)" >/dev/null; sleep 25; echo "after 25 s: $(look)"
hdiutil detach -quiet -force $v; sleep 1; hdiutil attach -quiet -nobrowse "$d"; several 10 0.3; sleep 8; echo "some seconds later: $(look)  $(kinds)"
echo "=== its disk is away while it is paused"
ctl pause >/dev/null; sleep 2; echo "paused: $(look)  $(kinds)"; hdiutil detach -quiet -force $v; sleep 1; hdiutil attach -quiet -nobrowse "$d"; several 4 0.5
ctl resume >/dev/null; several 6 0.3; sleep 8; echo "some seconds later: $(look)  $(kinds)"
echo "=== its disk is away while its memory is released"
ctl pause >/dev/null; sleep 12; echo "released: $(look)  $(kinds)"; hdiutil detach -quiet -force $v; sleep 1; hdiutil attach -quiet -nobrowse "$d"; several 4 0.5
ctl resume >/dev/null; several 6 0.3; sleep 8; echo "some seconds later: $(look)  $(kinds)"
echo "=== its disk is away for two minutes"
hdiutil detach -quiet -force $v; several 6 20; hdiutil attach -quiet -nobrowse "$d"; several 6 0.5
ctl apply --item "$(titled clock)" >/dev/null; sleep 1; hdiutil detach -quiet -force $v; rm -f "$d"; stop
logs 12m 30 | grep -v 'are unavailable' | cut -c1-240
echo "=== pages"
swiftc -O probe/pageshot.swift -o "$run/pageshot" 2>&1 | grep 'error:'; "$run/pageshot" 2>&1 | cut -c1-220
