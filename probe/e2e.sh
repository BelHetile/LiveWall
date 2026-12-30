#!/bin/bash
# Every end-to-end suite of the project on a Mac with a real desktop.
set -u
root="$PWD"; out="$root/out"; mkdir -p "$out"
brew install ffmpeg yt-dlp deno >/dev/null 2>&1
bash scripts/fixtures.sh > "$out/fixtures.txt" 2>&1; tail -1 "$out/fixtures.txt"
cargo test --locked -p livewall --features test-support --tests --no-run 2>&1 | tail -3
for suite in e2e_ipc e2e_desktop e2e_hotkeys e2e_media e2e_adaptive_fps e2e_wallpaper_tint e2e_playlists e2e_phase2 e2e_persistence e2e_conversion e2e_references e2e_privacy_transaction e2e_storage e2e_updater; do
  pkill -9 -x LiveWall; sleep 1
  case $suite in e2e_desktop|e2e_hotkeys|e2e_media) more="";; *) more="-- --include-ignored --test-threads=1";; esac
  began=$(date +%s)
  LW_E2E=1 perl -e 'alarm shift; exec @ARGV' 900 cargo test --locked -p livewall --features test-support --test $suite $more > "$out/$suite.txt" 2>&1; code=$?
  echo "=== $suite: exit $code, $(( $(date +%s) - began )) s"
  grep -E '^test |test result|panicked|assertion|left:|right:|FAIL|error|skipped|^ok|passed' "$out/$suite.txt" | head -60
done
log show --last 40m --info --style compact --predicate 'subsystem == "io.github.belhetile.livewall" AND messageType >= error' | tail -30
ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i livewall
