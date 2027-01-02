#!/bin/bash
# A web wallpaper with a film of its own and a picture chosen in its settings. Its library is on a disk that is pulled out.
# The color of the page tells what it has: green = film and picture, blue = the same under another address of its folder,
# red = no picture, yellow = the film stands still, gray = nothing yet.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
sw_vers -productVersion
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set '{"optimize_on_import":false,"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0,"transition":{"kind":"none"}}' | head -c 60; echo
page="$run/pagedisk"; mkdir -p "$page"; cp "$run/busy.mp4" "$page/film.mp4"
cat > "$page/index.html" <<'EOF'
<!doctype html><meta charset="utf-8"><style>*{margin:0}body{background:#808080;height:100vh}video{position:absolute;width:9px;height:9px;opacity:.01}</style>
<body><video id="film" src="film.mp4" autoplay loop muted playsinline></video><script>
let picture = 'none', last = -1;
const film = document.getElementById('film');
window.wallpaperPropertyListener = { applyUserProperties(given) {
  if (!given.photo || !given.photo.value) return;
  const one = new Image(); one.onload = () => { picture = 'fine'; }; one.onerror = () => { picture = 'missing'; }; one.src = 'file:///' + given.photo.value;
} };
setInterval(() => {
  const moves = !film.error && film.currentTime !== last; last = film.currentTime;
  const other = location.pathname.includes('//');
  document.body.style.background = picture !== 'fine' ? '#ff0000' : !moves ? '#ffff00' : other ? '#0000ff' : '#00ff00';
}, 300);
</script></body>
EOF
echo '{"title":"Page on a disk","type":"web","file":"index.html","contentrating":"Everyone","general":{"properties":{"photo":{"type":"file","text":"Photo","value":""}}}}' > "$page/project.json"
photo="$run/Моё фото #1, 100%.png"; cp "$run/green.png" "$photo"
d="$run/pagedisk.dmg"; name='LW Диск #1 50%'; v="/Volumes/$name"
hdiutil create -quiet -size 300m -fs APFS -volname "$name" "$d" && hdiutil attach -quiet -nobrowse "$d"; ls -d /Volumes/*
ctl library add "$page" "$run/red.png" | json "[(r['status'], r['title'], r['reason']) for r in data['results']]"; sleep 2
item=$(titled "Page on a disk"); ctl set-property "$item" photo "$photo" | head -c 300; echo
plan=$(ctl storage plan "$v" | json "data['plan']['id'] if 'plan' in data else data.get('id', data)"); echo "plan $plan"; ctl storage migrate "$plan" --consent | head -c 200; echo
for _ in $(seq 40); do sleep 1; ctl storage status | grep -q restart-required && break; done; stop; start; sleep 3; ctl storage status | json "data.get('media-root') or data"
conceal; ctl apply --item "$item" >/dev/null; sleep 6; echo "before: $(look)  $(now)"; find "$v" -path '*livewall-files*' -type f
for away in 1 8 40; do
  hdiutil detach -quiet -force "$v"; sleep "$away"; echo "=== away for $away s: $(look)"
  hdiutil attach -quiet -nobrowse "$d"; for _ in 1 2 3 4 5 6; do sleep 1; echo "   $(look)  $(now)"; done; sleep 12; echo "   later: $(look)"
done
echo "=== its memory is released"; ctl settings set '{"stop_after_seconds":5}' >/dev/null; ctl pause >/dev/null; sleep 13; echo "released: $(look)  $(now)"; ctl resume >/dev/null; sleep 5; echo "goes on: $(look)  $(now)"
echo "=== another picture while the disk is there"; cp "$run/red.png" "$run/Другое + фото?.png"; ctl set-property "$item" photo "$run/Другое + фото?.png" | head -c 200; echo; sleep 3; echo "$(look)"; find "$v" -path '*livewall-files*' -type f
ctl apply --item "$(titled red)" >/dev/null; sleep 1; stop; hdiutil detach -quiet -force "$v"; rm -f "$d"
logs 12m 30 | grep -v 'are unavailable' | cut -c1-240
