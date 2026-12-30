#!/bin/bash
# People who come from 2.3.0 with a video on the desktop, and which setting makes the new version fall.
source probe/common.sh
prepare
folder_of() { ctl folder create "$1" | json "data.get('id') or data"; }
storage() { ctl storage status | json "'jobs idle %s, phase %s' % (data.get('media-jobs-idle'), data.get('phase'))"; }
files() { (cd "$support" && find . -type f | grep -v -E 'Thumbs|Tools|Wallpapers/' | sort | tr '\n' ' '); echo; }

echo; echo "################ 2.3.0 left with a video on the desktop"
use old; fresh; start; sleep 2
ctl settings set '{"optimize_on_import":false,"open_library_at_launch":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true}' >/dev/null
ctl library add "$run"/{green,red}.png "$run"/{blue,gold,busy}.mp4 "$run/anim.gif" "$root/probe/clock" >/dev/null; sleep 4
for one in green blue busy; do ctl apply --item "$(titled $one)" --target default >/dev/null; sleep 4; done
echo "2.3.0: $(look); $(windows)"; stop; sleep 1; echo "files after quitting: $(files)"
use fix3; start; sleep 6; conceal; echo "after the upgrade: $(look); windows $(windows); now $(now)"; echo "files: $(files)"
echo "delete one that was never shown: $(ctl library remove "$(titled gold)" | head -c 300)"
echo "delete one that was shown before: $(ctl library remove "$(titled blue)" | head -c 300)"
echo "delete the one on the desktop: $(ctl library remove "$(titled busy)" | head -c 300)"; sleep 2; echo "now $(now); $(look)"
secret=$(folder_of Secret); echo "move to a folder: $(ctl library move "$(titled red)" --folder "$secret" | head -c 200)"; echo "lock it: $(ctl folder lock "$secret" --locked true | head -c 300)"
echo "storage before a rotation: $(storage)"; echo "rotate: $(ctl rotate "$(titled green)" | head -c 80)"; for wait in 5 30; do sleep $wait; echo "  $wait s later: $(storage)"; done
stop; start; sleep 6; echo "after a restart: $(storage); $(look); now $(now)"; stop; sleep 1; echo "after quitting: $(look); $(pictures)"

echo; echo "################ which setting makes it fall"
trial() {
  local v="$1" name="$2" settings="$3" before after reply
  pgrep -x LiveWall >/dev/null && stop
  fresh; mkdir -p "$support"; chmod 700 "$support"
  printf '{"v":1,"items":[],"folders":[],"placement":{}}\n' > "$support/library.json"; [ -n "$settings" ] && echo "$settings" > "$support/settings.json"; chmod 600 "$support"/*.json
  open "$app" --stderr "$out/stderr-$v-$name.txt"; for _ in $(seq 40); do ctl status >/dev/null && break; sleep 0.25; done
  reply=$(ctl library add "$run/green.png" | head -c 90); sleep 3; before=$(pgrep -x LiveWall | head -1)
  echo "$v, $name: $( [ -n "$before" ] && echo alive || echo GONE ); $reply"; [ -s "$out/stderr-$v-$name.txt" ] && head -c 700 "$out/stderr-$v-$name.txt"
}
nothing='{"next":null,"previous":null,"pause":null,"mute":null,"random":null,"volume_up":null,"volume_down":null,"lock":null}'
for v in new fix3; do
  use "$v"
  trial "$v" plain ''
  trial "$v" all '{"open_library_at_launch":false,"dock_icon":false,"auto_rotate":false,"optimize_on_import":false,"copy_added_files":true,"muted":true,"scenes":{"listen":false},"hotkeys":'"$nothing"'}'
  trial "$v" dock '{"dock_icon":false}'
  trial "$v" closed '{"open_library_at_launch":false}'
  trial "$v" keys '{"hotkeys":'"$nothing"'}'
  trial "$v" sound '{"scenes":{"listen":false}}'
done
use old; trial old all '{"open_library_at_launch":false,"dock_icon":false,"auto_rotate":false,"optimize_on_import":false,"muted":true,"scenes":{"listen":false},"hotkeys":'"$nothing"'}'
stop 2>/dev/null
python3 probe/crash.py 6
