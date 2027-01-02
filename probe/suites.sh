#!/bin/bash
# The end-to-end suites of the repository, one after another. When one fails, macOS itself has to play the same videos.
set -u
root="$PWD"; out="$root/out"; run="$root/run"; mkdir -p "$out" "$run"
command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
bash scripts/fixtures.sh > "$out/fixtures.txt" 2>&1; tail -3 "$out/fixtures.txt"
swiftc -O probe/play.swift -o "$run/play" 2>&1 | grep error
media="$root/target/fixtures"
# The video driver of these Macs hangs now and then. Not even a signal ends a program then, and nothing that plays a video works.
alone() {
  "$run/play" "$@" > "$out/play.txt" 2>&1 & local player=$!
  for _ in $(seq 90); do kill -0 $player 2>/dev/null || { cut -c1-300 "$out/play.txt"; return; }; sleep 1; done
  echo "   THIS MAC HANGS: macOS alone plays nothing for 90 s"; cut -c1-300 "$out/play.txt"; (sample $player 2 2>/dev/null & sleep 8) | head -40; kill -9 $player; sleep 3
  kill -0 $player 2>/dev/null && { echo "   and its player cannot be ended"; exit 1; }
}
echo "macOS alone, before: "; alone "$media/clip-hevc-1080p30.mp4" "$media/clip-h264-720p60.mp4" "$media/clip-4k-hevc-60.mp4"
cargo test --locked -p livewall --features test-support --tests --no-run 2>&1 | tail -1
ask_macos() {
  echo "   macOS alone now: "; alone "$media/clip-hevc-1080p30.mp4" "$media/clip-h264-720p60.mp4"
  ps -axo pid,stat,etime,time,command | grep -E 'VTDecoder|VTEncoder|mediaserverd|coremedia|LiveWall' | grep -v grep | cut -c1-200
  log show --last 3m --style compact --predicate '(process == "LiveWall" OR process CONTAINS "VTDecoder" OR process == "mediaserverd") AND (messageType == error OR messageType == fault)' 2>/dev/null | tail -40 | cut -c1-300
}
once() {
  pkill -9 -x LiveWall; sleep 1; local began; began=$(date +%s)
  LW_E2E=1 perl -e 'alarm shift; exec @ARGV' 700 cargo test --locked -p livewall --features test-support --test "$1" -- --include-ignored --test-threads=1 > "$out/$1$2.txt" 2>&1
  local code=$?
  echo "=== $1$2: exit $code, $(( $(date +%s) - began )) s, $(grep -E '^test result|: ok$|skipped|verified' "$out/$1$2.txt" | tail -1)"
  [ $code = 0 ] && return
  grep -E -A4 '^test .*FAILED|panicked' "$out/$1$2.txt" | head -24 | cut -c1-400; ask_macos
}
for turn in $(seq 1 "${times:-6}"); do once e2e_desktop "-$turn"; done
for suite in ${suites:-e2e_hotkeys e2e_ipc e2e_media e2e_conversion e2e_persistence e2e_phase2 e2e_playlists e2e_privacy_transaction e2e_references e2e_storage e2e_updater e2e_wallpaper_tint e2e_adaptive_fps e2e_pulled_disk}; do once "$suite" ""; done
for turn in 7 8 9; do once e2e_desktop "-$turn"; done; once e2e_media "-2"; once e2e_hotkeys "-2"
