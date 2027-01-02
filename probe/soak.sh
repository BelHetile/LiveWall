#!/bin/bash
# A long run of random actions over every kind of wallpaper, with two desktops.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1920x1080:rate=30 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 8 -c:v hevc_videotoolbox -b:v 6000k -tag:v hvc1 -pix_fmt yuv420p -c:a aac -shortest "$run/sound.mp4"
ffmpeg -y -loglevel error -f lavfi -i testsrc2=size=1080x1920:rate=24 -t 1.2 -c:v libx264 -pix_fmt yuv420p "$run/short.mp4"
mkdir -p "$run/scene" "$run/engine/assets/shaders" "$run/engine/assets/materials/util"; : > "$run/engine/assets/shaders/common.h"; : > "$run/engine/assets/materials/util/white.tex"
echo '{"title":"Soak Scene","type":"scene","file":"scene.json"}' > "$run/scene/project.json"; cp "$run/green.png" "$run/scene/preview.png"
echo '{"general":{"clearcolor":"1 0 1","orthogonalprojection":{"width":1280,"height":720}},"objects":[]}' > "$run/scene/scene.json"
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
use fixed; fresh; start; sleep 3
ctl settings set "{\"optimize_on_import\":false,\"scenes\":{\"listen\":false,\"engine_folder\":\"$run/engine\"},\"volume\":0,\"open_library_at_launch\":false,\"pause_when_maximized\":false}" | head -c 200; echo
ctl library add "$run"/{green,red}.png "$run"/{blue,gold,busy,sound,short}.mp4 "$run/anim.gif" "$root/probe/clock" "$root/probe/drag" "$run/scene" | json "(data['added'], data['skipped'], [i['reason'] for i in data['results'] if i['reason']])"
add_space; sleep 2
python3 probe/soak.py "${minutes:-100}" "$run/green.png,$run/red.png,$run/blue.mp4,$run/short.mp4,$run/sound.mp4,$run/anim.gif,$root/probe/clock,$run/scene"
pictures; stop; pictures
logs 30m 60 | grep -v 'updates are unavailable' | cut -c1-300 | tail -25
