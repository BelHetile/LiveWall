#!/bin/bash
# What happens to people who come from 2.3.0.
source probe/common.sh
prepare
folder_of() { ctl folder create "$1" | json "data.get('id') or data"; }
old_library() {
  use old; fresh; start; sleep 2
  ctl settings set '{"optimize_on_import":false,"open_library_at_launch":false,"auto_rotate":true,"rotate_minutes":17,"volume":0.4,"transition":{"kind":"wave"},"scenes":{"listen":false}}' >/dev/null
  ctl library add "$run"/{green,red}.png "$run"/{blue,gold,busy}.mp4 "$run/anim.gif" "$root/probe/clock" "$root/probe/drag" >/dev/null; sleep 4
  nature=$(folder_of Nature); ctl library move "$(titled green)" --folder "$nature" >/dev/null
  ctl set-item "$(titled blue)" --speed 1.5 >/dev/null; ctl item-hotkey "$(titled red)" ctrl+opt+1 >/dev/null; ctl library rename "$(titled gold)" --title "Моё золото" >/dev/null
  for one in green blue busy red; do ctl apply --item "$(titled $one)" --target default >/dev/null; sleep 3; done
}
facts_of() {
  ctl library list | json "json.dumps(data, sort_keys=True, indent=1, ensure_ascii=False)" > "$run/library-$1.txt"
  ctl settings get | json "json.dumps(data, sort_keys=True, indent=1)" > "$run/settings-$1.txt"
}
tree() { (cd "$support" && find . -type f | grep -v -E 'Thumbs|Tools' | sort | head -60); }
why() { log show --last 1m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | grep -v 'takeover' | tail -4 | cut -c1-400; }

echo; echo "################ a clean 2.3.0, then 2.4.0"
old_library; facts_of before; echo "before: $(look); $(windows)"; stop; sleep 1; echo "files:"; tree; cp -R "$support" "$run/kept-2.3.0"
echo "--- the command of the README, while 2.3.0 is installed"; bash scripts/install.sh 2>&1 | tail -6
use new; start; sleep 5; conceal; shot upgrade-1
echo "after: $(look); windows $(windows); now $(now)"; facts_of after
echo "library, what is different:"; diff "$run/library-before.txt" "$run/library-after.txt" | grep -E '^[<>]' | sort | uniq -c | sort -rn | head -40
echo "settings, what is different:"; diff "$run/settings-before.txt" "$run/settings-after.txt" | head -40
echo "--- deleting a wallpaper of 2.3.0 that is not on the desktop"; echo "$(ctl library remove "$(titled busy)" | head -c 400)"
echo "--- a folder made private with a wallpaper of 2.3.0 in it"
secret=$(folder_of Secret); echo "move: $(ctl library move "$(titled blue)" --folder "$secret" | head -c 300)"; echo "lock: $(ctl folder lock "$secret" --locked true | head -c 400)"
echo "--- the same with a wallpaper added now"
cp "$run/red.png" "$run/late.png"; ctl library add "$run/late.png" >/dev/null; sleep 2; echo "delete: $(ctl library remove "$(titled late)" | head -c 300)"
echo "--- rotating a picture of 2.3.0, then moving the library"
echo "rotate: $(ctl rotate "$(titled green)" | head -c 300)"; sleep 4; mkdir -p "$run/disk"
plan=$(ctl storage plan "$run/disk"); echo "plan: $(echo "$plan" | head -c 500)"; sleep 2
echo "status: $(ctl storage status | head -c 700)"; id=$(ctl storage status | json "(data.get('plan') or {}).get('id') or data.get('id')"); echo "migrate: $(ctl storage migrate "$id" --consent | head -c 400)"; sleep 8; echo "status: $(ctl storage status | head -c 500)"
stop; echo "--- a second start of 2.4.0"; start; sleep 3; echo "$(look); now $(now)"; stop
echo "--- 2.3.0 again after 2.4.0"; use old; start; sleep 4; echo "$(look); now $(now); $(ctl library list | json "len(data['items'])") wallpapers"; stop

echo; echo "################ 2.3.0 was killed, then 2.4.0"
old_library; pkill -9 -x LiveWall; sleep 2; echo "files:"; tree; echo "the picture of the system: $(pictures)"
use new; start; sleep 3; shot upgrade-2-killed; why; press 'key code 36' >/dev/null; sleep 2; echo "runs: $(pid)"; pkill -9 -x LiveWall
echo "2.3.0 once more, quit, then 2.4.0:"; use old; start; sleep 5; stop; echo "files:"; tree | grep -v -E 'Wallpapers|Stills'; use new; start; sleep 3; echo "$(look); now $(now)"; stop

echo; echo "################ 2.3.0 without a single wallpaper, then 2.4.0"
use old; fresh; start; sleep 2; ctl settings set '{"volume":0.5,"open_library_at_launch":true}' >/dev/null; sleep 1; stop; echo "files:"; tree
use new; start; sleep 3; shot upgrade-3-no-wallpapers; why; echo "runs: $(pid)"; pkill -9 -x LiveWall

echo; echo "################ a damaged library file"
for v in old new; do
  use old; fresh; start; sleep 2; ctl library add "$run/green.png" >/dev/null; sleep 3; stop
  [ $v = new ] && { use new; start; sleep 3; stop; }
  use $v; printf '{"v":1,"items":[' > "$support/library.json"; start; sleep 3; echo "$v runs: $(pid)"; shot "upgrade-4-damaged-$v"; why; stop 2>/dev/null
done

echo; echo "################ the folder of LiveWall is a link to another disk"
for v in old new; do
  use old; fresh; mkdir -p "$run/elsewhere-$v"; ln -s "$run/elsewhere-$v" "$support"
  use $v; start; sleep 3; echo "$v runs: $(pid)"; why; stop 2>/dev/null; rm -f "$support"
done
logs 5m 5
