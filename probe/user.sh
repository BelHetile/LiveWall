#!/bin/bash
# The same steps of an ordinary user in the released version and in the new one.
source probe/common.sh
prepare
echo "=== facts of this Mac"; sw_vers | tr '\n' ' '; echo; "$run/facts"
echo "the desktop before LiveWall: $(look), $(pictures)"
apply() { ctl apply --item "$1" --target default "${@:2}"; }

steps() {
  v="$1"
  echo; echo "################ $v"
  use "$v"; fresh; start; sleep 4; shot "$v-01-first-run"
  echo "status: $(ctl status | head -c 700)"
  ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}' >/dev/null
  ctl library add "$run"/{green,red}.png "$run"/{blue,gold,clock,busy}.mp4 "$run/anim.gif" "$root/probe/clock" "$root/probe/drag" | head -c 400; echo
  sleep 3; echo "library: $(ctl library list | json "[(i['title'], i['kind']) for i in data['items']]")"
  local green red blue gold clock; green=$(titled green); red=$(titled red); blue=$(titled blue); gold=$(titled gold); clock=$(ctl library list | json "next((i['id'] for i in data['items'] if i['title'] == 'clock' and i['kind'] == 'video'), '')")

  echo "--- a picture on the desktop (green 32.192.64)"
  echo "reply: $(apply "$green" | head -c 200)"; sleep 4; conceal
  echo "screen: $(look); windows: $(windows); now: $(now)"; shot "$v-02-picture"
  echo "the system's own picture: $(pictures)"; echo "desktop report: $(ctl desktop | head -c 700)"

  echo "--- every kind on the desktop"
  for one in busy anim "Probe Page" Drag; do apply "$(titled "$one")" >/dev/null; sleep 5; echo "$one: screen $(look); windows $(windows); now $(now)"; shot "$v-03-$(echo $one | tr -d ' ')"; done

  echo "--- transitions"
  apply "$green" >/dev/null; sleep 3
  seam "picture to video, fade of 1.5 s" apply "$blue" -t fade --duration 1.5
  seam "video to video, fade of 1.5 s" apply "$gold" -t fade --duration 1.5
  seam "video to picture, sweep of 1.5 s" apply "$green" -t left --duration 1.5
  seam "picture to video, at once" apply "$blue" -t none
  seam "video to video, at once" apply "$gold" -t none

  echo "--- a video over other desktops (the brighter, the further it has played)"
  apply "$clock" >/dev/null; sleep 25; echo "after 25 s: $(look)"
  echo "adding a desktop: $(add_space)"; sleep 3; "$run/facts" | grep -A9 '^display'
  echo "after adding: $(look); windows: $(windows); now: $(now)"; shot "$v-04-two-desktops"
  turn 124 3; echo "on the second desktop: $(look); windows: $(windows)"; shot "$v-05-second"
  turn 123 3; echo "back on the first: $(look); windows: $(windows)"

  echo "--- a wallpaper of its own on the second desktop (red 192.32.32)"
  turn 124 2; local second; second=$(ctl spaces | json "data['topology']['current']"); echo "second desktop is '$second'"
  echo "reply: $(ctl apply --item "$red" --target space --target-id "$second" | head -c 300)"; sleep 3
  echo "second: $(look); windows: $(windows)"; turn 123 3; echo "first: $(look); windows: $(windows)"

  echo "--- next, while an app is in full screen"
  apply "$green" >/dev/null; sleep 2; echo "before: $(now)"
  open -a TextEdit "$root/probe/common.sh"; sleep 3; press 'set value of attribute "AXFullScreen" of window 1 of process "TextEdit" to true' >/dev/null; sleep 4
  shot "$v-06-full-screen"; "$run/facts" | grep 'current:'
  echo "next: $(ctl next | head -c 300)"; sleep 1
  press 'set value of attribute "AXFullScreen" of window 1 of process "TextEdit" to false' >/dev/null; sleep 4; osascript -e 'quit app "TextEdit"'; sleep 2
  echo "back on the desktop: $(look); now: $(now); windows: $(windows)"

  echo "--- screen locked and unlocked"
  apply "$clock" >/dev/null; sleep 20; echo "after 20 s: $(look)"
  "$run/post" com.apple.screenIsLocked; sleep 4; echo "locked: $(look); windows: $(windows)"
  "$run/post" com.apple.screenIsUnlocked; sleep 3; echo "unlocked: $(look); windows: $(windows)"

  echo "--- rotation of 1 minute with a lock in the middle"
  ctl settings set '{"auto_rotate":true,"rotate_minutes":1}' >/dev/null; local began before; began=$(date +%s); before=$(now)
  sleep 40; "$run/post" com.apple.screenIsLocked com.apple.screenIsUnlocked
  for _ in $(seq 45); do [ "$(now)" != "$before" ] && break; sleep 2; done; echo "changed after $(( $(date +%s) - began )) s"
  ctl settings set '{"auto_rotate":false}' >/dev/null

  echo "--- a second display"
  apply "$green" >/dev/null; sleep 2
  "$run/second" 24 & local extra=$!; sleep 8; "$run/facts" | grep -E '^(screen|display|separate)'
  echo "two displays: $(look); windows: $(windows); now: $(now)"; screencapture -x "$out/$v-07-main.png" "$out/$v-07-second.png"; for n in main second; do sips -Z 700 "$out/$v-07-$n.png" >/dev/null 2>&1; done
  echo "choosing another one: $(apply "$red" | head -c 160)"; sleep 3; echo "two displays: $(look); windows: $(windows)"
  wait $extra; sleep 4; echo "one display again: $(look); windows: $(windows)"

  echo "--- a crash, a new start and quitting"
  apply "$blue" >/dev/null; sleep 6; pkill -9 -x LiveWall; sleep 2; echo "without LiveWall: $(look); $(pictures)"; shot "$v-08-after-crash"
  start; sleep 5; conceal; echo "started again: $(look); windows: $(windows); now: $(now)"
  stop; sleep 2; echo "after quitting: $(look); $(pictures)"; shot "$v-09-after-quit"
}

steps old
echo; echo "################ upgrade of the 2.3.0 library"
use old; start; sleep 3
ctl folder create Nature >/dev/null; ctl settings set '{"auto_rotate":true,"rotate_minutes":17,"volume":0.4,"transition":{"kind":"wave"}}' >/dev/null
ctl set-item "$(titled blue)" --speed 1.5 >/dev/null; ctl item-hotkey "$(titled red)" ctrl+opt+1 >/dev/null; ctl library rename "$(titled gold)" --title "Моё золото" >/dev/null
ctl apply --item "$(titled red)" --target default >/dev/null; sleep 3
facts_of() { ctl library list | json "json.dumps(data, sort_keys=True, indent=1, ensure_ascii=False)" > "$run/library-$1.txt"; ctl settings get | json "json.dumps(data, sort_keys=True, indent=1)" > "$run/settings-$1.txt"; }
facts_of before; stop; ls -la "$support" > "$run/files-before.txt"; cp -R "$support" "$run/library-of-2.3.0"
use new; start; sleep 5; conceal; shot upgrade-1; echo "after the upgrade: $(look); windows: $(windows); now: $(now)"; facts_of after
echo "library:"; diff "$run/library-before.txt" "$run/library-after.txt" | head -60; echo "settings:"; diff "$run/settings-before.txt" "$run/settings-after.txt" | head -40
echo "files:"; ls -la "$support"; stop
echo "back to 2.3.0 with the library of 2.4.0"; use old; start; sleep 4; echo "$(look); now: $(now); $(ctl library list | json "len(data['items'])") items"; stop
steps new
echo "=== log"; logs 40m 60
