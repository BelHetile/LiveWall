#!/bin/bash
# Whether videos and GIFs look the same on the screen after LiveWall has converted them, and what a writer of macOS takes.
source probe/common.sh
prepare; n=0
for one in mean tags onscreen; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep 'error:'; done
bash probe/make.sh || exit 1
ff() { ffmpeg -y -loglevel error "$@"; }
flat="color=c=0x4080C0:size=1280x720:rate=30:duration=3"
ff -f lavfi -i "$flat" -vf "scale=out_color_matrix=bt709,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709" -c:v libx264 -pix_fmt yuv420p -movflags +write_colr "$run/hd.mp4"
ff -f lavfi -i "$flat" -vf "scale=out_color_matrix=bt709" -c:v libx264 -pix_fmt yuv420p "$run/silent.mp4"
ff -f lavfi -i "$flat" -vf "scale=out_color_matrix=bt601,setparams=color_primaries=smpte170m:color_trc=smpte170m:colorspace=smpte170m" -c:v libx264 -pix_fmt yuv420p -movflags +write_colr "$run/ntsc.mp4"
ff -f lavfi -i "$flat" -vf "scale=out_color_matrix=bt601,setparams=color_primaries=bt470bg:color_trc=bt709:colorspace=bt470bg" -c:v libx264 -pix_fmt yuv420p -movflags +write_colr "$run/pal.mp4"
ff -f lavfi -i "$flat" -vf "scale=out_color_matrix=bt601,setparams=color_primaries=smpte170m:color_trc=smpte170m:colorspace=smpte170m" -c:v libx264 -pix_fmt yuv420p "$run/inside.mp4"
ff -f lavfi -i "$flat" -vf "scale=out_color_matrix=bt709,setparams=color_primaries=bt709:color_trc=iec61966-2-1:colorspace=bt709" -c:v libx264 -pix_fmt yuv420p -movflags +write_colr "$run/screen.mp4"
ff -f lavfi -i "color=c=0x4080C0:size=640x360:rate=10:duration=1" -filter_complex "split[a][b];[a]palettegen[p];[b][p]paletteuse=dither=none" "$run/plain.gif"
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
echo "=== a GIF behind the library window"
ctl library add "$run/hd.mp4" "$run/plain.gif" >/dev/null; sleep 2
for f in hd plain hd plain; do ctl apply --item "$(titled $f)" >/dev/null; sleep 3; echo "$f with the window: $(look), $(now)"; shot "gif-$((n += 1))-$f"; done
"$run/onscreen" | head -16
ctl optimize "$(titled plain)" >/dev/null; sleep 6; echo "plain converted, with the window: $(look)"; shot "gif-$((n += 1))-converted"
ctl library remove "$(titled hd)" >/dev/null; ctl library remove "$(titled plain)" >/dev/null; conceal; echo "=== without the window"
ctl settings set '{"optimize_on_import":false,"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"pause_when_focused":false,"stop_after_seconds":0,"transition":{"kind":"none"}}' >/dev/null
for f in hd silent ntsc pal inside screen plain; do
  file="$run/$f.mp4"; [ -e "$file" ] || file="$run/$f.gif"
  ctl library add "$file" >/dev/null; sleep 1; id=$(titled "$f"); ctl apply --item "$id" >/dev/null; sleep 3; before=$(look)
  ctl optimize "$id" >/dev/null; for _ in $(seq 60); do [ "$(ctl optimize-status "$id" | json "data.get('state')")" = done ] && break; sleep 0.5; done; sleep 3
  new=$(ctl library list | json "next((i['path'] for i in data['items'] if i['id'] == '$id'), '')")
  echo "$f: on the screen before $before, after $(look); $(basename "$new" | sed 's/.*\.//'), $(now)"; "$run/mean" "$file" "$new" 2>&1 | cut -c1-200 | sed 's/^/    /'; "$run/tags" "$new" | cut -c38-260 | sed 's/^/    /'
done
stop; logs 10m 12 | cut -c1-240