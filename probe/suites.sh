#!/bin/bash
# The end-to-end suites of the repository, one after another.
set -u
root="$PWD"; out="$root/out"; mkdir -p "$out"
command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
bash scripts/fixtures.sh > "$out/fixtures.txt" 2>&1; tail -3 "$out/fixtures.txt"
cargo test --locked -p livewall --features test-support --tests --no-run 2>&1 | tail -1
for suite in ${suites:-e2e_desktop e2e_hotkeys e2e_ipc e2e_media e2e_conversion e2e_persistence e2e_phase2 e2e_playlists e2e_privacy_transaction e2e_references e2e_storage e2e_updater e2e_wallpaper_tint e2e_adaptive_fps}; do
  pkill -9 -x LiveWall; sleep 1; began=$(date +%s)
  LW_E2E=1 perl -e 'alarm shift; exec @ARGV' 700 cargo test --locked -p livewall --features test-support --test $suite -- --include-ignored --test-threads=1 > "$out/$suite.txt" 2>&1
  echo "=== $suite: exit $?, $(( $(date +%s) - began )) s, $(grep -E '^test result|: ok$|skipped' "$out/$suite.txt" | tail -1)"
  grep -E -A4 '^test .*FAILED|panicked' "$out/$suite.txt" | head -24 | cut -c1-400
done