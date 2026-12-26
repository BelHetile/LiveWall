#!/bin/bash
# Sourced by scenario.sh: the page has to follow the active desktop, and the other one keeps its picture.
add_space() {
  osascript <<'AS'
do shell script "open -b com.apple.exposelauncher"
delay 2
tell application "System Events" to tell process "Dock"
  set found to "nothing"
  try
    set bar to group "Spaces Bar" of group 1 of group "Mission Control"
    click button 1 of bar
    set found to "group 1"
  on error one
    try
      set found to "names: " & (name of every UI element of group "Mission Control" as text) & " / " & one
    on error two
      set found to "elements: " & (name of every UI element as text) & " / " & two
    end try
  end try
end tell
delay 1
tell application "System Events" to key code 53
return found
AS
}
turn() { osascript -e "tell application \"System Events\" to key code $1 using control down"; sleep "$2"; }

echo "=== spaces"
start spaces --env LIVEWALL_TEST_UNLOCKED=1
ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
ctl library add "$root/probe/clock" >/dev/null; page=$(ctl library list | tr '{' '\n' | grep '"kind":"web"' | tail -1 | of)
ctl apply --item "$page" --target default >/dev/null; sleep 5; conceal
echo "adding a desktop: $(add_space)"; sleep 2
ctl spaces; ctl windows; shot space-1-first
turn 124 0.05; for n in 1 2 3 4; do quick "turn-$n"; done; sleep 2
ctl spaces; ctl windows; shot space-2-second; webs
turn 123 0.05; for n in 5 6 7 8; do quick "turn-$n"; done; sleep 2
shot space-3-back; ctl windows
agents() { pgrep -x WallpaperAgent; pgrep -x Dock; pgrep -f WallpaperImageExtension; }
switches() {
  local a b; a=$(seconds "$(agents)"); b=$(seconds "$(pid)"); for _ in 1 2 3 4 5; do turn 124 1; turn 123 1; done
  echo "10 switches $1: the system $(less "$(seconds "$(agents)")" "$a") s, LiveWall $(less "$(seconds "$(pid)")" "$b") s"
}
turns="$(for n in 1 2 3 4 5 6 7 8; do echo "turn-$n"; done)"; for n in $turns; do sips -Z 500 "$out/$n.png" >/dev/null 2>&1; done
ctl library add "$root/run/gold.mp4" >/dev/null; ctl apply --item "$(titled gold)" --target default >/dev/null; sleep 6
ctl library add "$root"/run/pics/1.png "$root"/run/pics/2.png >/dev/null
shown() { ctl windows | python3 -c 'import json, sys; print(" ".join(("[" + (w["space"] or "first")[:5] + (" active" if w["active"] else "") + "] " + str(w["item"])[:8]) for w in json.load(sys.stdin)["data"]["windows"]))'; }
turn 124 2; second=$(ctl windows | python3 -c 'import json, sys; print(next(w["space"] for w in json.load(sys.stdin)["data"]["windows"] if w["active"]))')
echo "shared:            $(shown)"; ctl apply --item "$(titled 1)" --target space --target-id "$second" >/dev/null; sleep 1
echo "one of its own:    $(shown)"; ctl next >/dev/null; sleep 1; echo "next on it:        $(shown), menu: $(ctl menu | python3 -c 'import json, sys; print(json.load(sys.stdin)["data"]["items"][0]["title"])')"
turn 123 2; ctl next >/dev/null; sleep 1; echo "next on the first: $(shown), menu: $(ctl menu | python3 -c 'import json, sys; print(json.load(sys.stdin)["data"]["items"][0]["title"])')"
ctl apply --target space --target-id "$second" >/dev/null; ctl apply --item "$(titled gold)" --target default >/dev/null; sleep 3
switches "with a video"
pkill -9 -x LiveWall; sleep 2; shot space-4-system-first; turn 124 2; shot space-5-system-second; turn 123 2
switches "without LiveWall"
start spaces-again; sleep 4; ctl desktop | head -c 900; echo; stop; sleep 2; shot space-6-restored
app="$root/run/before/LiveWall.app"; start spaces-old; sleep 4; conceal; switches "with a video, old version"; stop; app="$new"
