#!/bin/bash
# Pictures of every part of the app, in Russian and English, light and dark, and what wallpapers do when the size of the display
# changes while they are shown.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/ax2.swift -o "$run/ax" 2>&1 | grep error; swiftc -O probe/mode.swift -o "$run/mode" 2>&1 | grep error
ax() { AX_ANY=1 "$run/ax" "$@" 2>&1 | head -2 | cut -c1-160; }
dark() { osascript -e "tell application \"System Events\" to tell appearance preferences to set dark mode to $1"; sleep 2; }
popover() { press 'tell process "LiveWall" to click menu bar item 1 of menu bar 2' >/dev/null; sleep 1.5; }
sw_vers -productVersion; "$run/mode" list
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; dark false; start; sleep 3
ctl settings set '{"language":"ru","optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}' | head -c 60; echo
ctl library add "$run"/{green,red}.png "$run"/{blue,gold,busy}.mp4 "$run/anim.gif" "$root/probe/clock" "$root/probe/scene" | json "[(r['status'], r['title']) for r in data['results']]"; sleep 5
echo "=== another size of the display while a wallpaper is shown"
sizes=(1024 768 1440 900 1920 1080 1280 720 1440 900)
for one in red busy "Probe Page" Moving anim; do
  ctl apply --item "$(titled "$one")" >/dev/null; sleep 3; echo "--- $one: $(look); $(now)"
  for n in 0 2 4 6 8; do echo "  $("$run/mode" "${sizes[$n]}" "${sizes[$((n + 1))]}"): $(sleep 3; look); $(now); corner $("$run/flash" 1 | cut -c1-90)"; done
done
shot tour-00-size; ctl apply --item "$(titled busy)" >/dev/null
echo "=== pictures"
id=$(ctl folder create "Природа" | json "data['id']" 2>/dev/null); ctl playlist create "Вечер" --item "$(titled green)" --item "$(titled busy)" >/dev/null
open "$app"; sleep 3; ax raise; press 'tell process "LiveWall" to set {position, size} of window 1 to {{0, 30}, {1440, 800}}' >/dev/null; sleep 1
ax click "StaticText:busy"; sleep 2; shot tour-01-view
ax press "RadioButton:Экран блокировки"; sleep 2; shot tour-02-lock
ax click "StaticText:Probe Page"; sleep 1; ax press "RadioButton:Настройки"; sleep 2; shot tour-03-page-settings
ax press "RadioButton:Вид"; sleep 1; ax key 19 cmd; sleep 2; shot tour-04-list; ax key 18 cmd; sleep 1
ax click "StaticText:Сейчас на экране"; sleep 2; shot tour-05-now
ax click "StaticText:Мастерская"; sleep 8; shot tour-06-workshop
ax click "StaticText:Вечер"; sleep 2; shot tour-07-playlist
ax click "StaticText:Все обои"; sleep 1.5; ax right "StaticText:blue"; sleep 1.5; shot tour-08-menu; ax key 53; sleep 1
ax click "StaticText:gold"; sleep 1; ax key 51; sleep 1.5; shot tour-09-delete; ax key 53; sleep 1
ax press "Button:добавить"; sleep 1.5; shot tour-10-folder; ax key 53; sleep 1
ax click "StaticText:Новый плейлист…"; sleep 1.5; shot tour-11-playlist; ax key 53; sleep 1
ax key 43 cmd; sleep 2; n=12
for tab in "Основные" "Оформление" "Воспроизведение" "Клавиши" "Приватность" "Правила паузы"; do ax press "Button:$tab"; sleep 1.5; shot "tour-$n-settings"; n=$((n + 1)); done
ax key 53; sleep 1; popover; shot tour-18-popover; ax key 53; sleep 1
press 'tell process "LiveWall" to click menu item 1 of menu 1 of menu bar item 2 of menu bar 1' >/dev/null; sleep 1.5; shot tour-19-about; ax key 13 cmd; sleep 1
dark true; ax raise; ax click "StaticText:busy"; sleep 1.5; shot tour-20-dark; ax key 43 cmd; sleep 1.5; shot tour-21-dark-settings; ax key 53; sleep 1; popover; shot tour-22-dark-popover; ax key 53; sleep 1
dark false; ctl settings set '{"language":"en"}' >/dev/null; sleep 2; ax raise; ax click "StaticText:blue"; sleep 1.5; shot tour-23-english; ax key 43 cmd; sleep 1.5; shot tour-24-english-settings; ax key 53; sleep 1
popover; shot tour-25-english-popover; ax key 53
stop; "$run/mode" 1024 768; logs 20m 60 | grep -E -i ' E | F |warn|error|fault|crash|ips' | cut -c1-260 | tail
