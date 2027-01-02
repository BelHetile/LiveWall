#!/bin/bash
# What the Dock shows of a minimized library when the private folders lock.
source probe/common.sh
prepare
cargo build --locked -p livewall --features test-support 2>&1 | tail -1; cargo build --locked -p lwctl 2>&1 | tail -1
bin="$root/target/debug"; export LIVEWALL_DATA_DIR="$run/mini-data" LIVEWALL_SOCKET="$run/mini.sock"
rm -rf "$LIVEWALL_DATA_DIR" "$LIVEWALL_SOCKET"; mkdir -p "$LIVEWALL_DATA_DIR"
c() { "$bin/lwctl" --json "$@" 2>&1; }
press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
run_app() { LIVEWALL_TEST_UNLOCKED=1 "$bin/LiveWall" >> "$out/mini-app.txt" 2>&1 & for _ in $(seq 60); do c status | grep -q '"ok"' && break; sleep 0.5; done; }
for one in onscreen ax; do swiftc -O "probe/$one.swift" -o "$run/$one" 2>&1 | grep error:; done
ax() { AX_ANY=1 AX_PID=$(pgrep -x LiveWall | head -1) "$run/ax" "$@"; }
run_app; c settings set '{"privacy":{"lock_on_idle":false}}' | cut -c1-60
c folder create Secret | cut -c1-200; folder=$(c library list | json "data['folders'][0]['id']")
for n in 1 2 3 4 5 6; do cp "$run/red.png" "$run/red$n.png"; done
c library add "$run"/red[1-6].png | cut -c1-120
for n in 1 2 3 4 5 6; do c library move --folder "$folder" "$(c library list | json "next(i['id'] for i in data['items'] if i['title'] == 'red$n')")" | cut -c1-120; done
c library add "$run/green.png" | cut -c1-120; c folder lock "$folder" --locked true | cut -c1-200
c quit >/dev/null; sleep 3; run_app; sleep 1; "$bin/LiveWall" >/dev/null 2>&1; sleep 2; "$run/onscreen" | head -6
ax click "StaticText:Secret"; sleep 2; press "get name of every window of process \"LiveWall\""; shot mini2-1-open
mini() { press "set value of attribute \"AXMinimized\" of window 1 of process \"LiveWall\" to $1" >/dev/null; sleep "$2"; }
mini true 2; shot mini2-2-minimized
c lock | cut -c1-120; sleep 2; shot mini2-3-locked
mini false 2; shot mini2-4-open-again; mini true 2; shot mini2-5-minimized-again
c quit >/dev/null; sleep 2; tail -5 "$out/mini-app.txt"