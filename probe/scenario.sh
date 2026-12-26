#!/bin/bash
set -u
root="$PWD"
out="$root/out"
export LIVEWALL_DATA_DIR="$root/run/data" LIVEWALL_SOCKET=/tmp/lw-probe.sock
mkdir -p "$LIVEWALL_DATA_DIR" "$root/run/engine/assets/shaders" "$root/run/engine/assets/materials/util"
: > "$root/run/engine/assets/shaders/common.h"
: > "$root/run/engine/assets/materials/util/white.tex"
swiftc -O probe/mouse.swift -o out/mouse
ctl() { "$root/target/debug/lwctl" --json "$@"; }
shot() { screencapture -x "$out/$1.png" && sips -Z 1280 "$out/$1.png" >/dev/null 2>&1; }
shot 0-desktop
"$root/target/debug/LiveWall" > "$out/livewall.txt" 2>&1 &
for _ in $(seq 40); do ctl status >/dev/null 2>&1 && break; sleep 0.5; done
ctl workshop files --folder "$root/run/engine"
id=$(ctl library add "$root/probe/drag" | tee /dev/stderr | sed -E 's/.*"id":"([^"]+)".*/\1/')
ctl apply --item "$id" --target default
sleep 6
osascript -e 'tell application "System Events" to set visible of process "LiveWall" to false' || true
sleep 1
ctl windows
shot 1-before
out/mouse 0.25 0.5 0.6 0.3
sleep 1
shot 2-after
log show --last 3m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall"' | tail -40
ctl quit