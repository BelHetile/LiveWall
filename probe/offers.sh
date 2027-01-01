#!/bin/bash
# The new check of the update inside the app, all cases on one Mac.
source probe/common.sh
clear() { pkill -9 -x LiveWallStaging; pkill -9 -x LiveWall; sleep 1; rm -rf /Applications/LiveWall*.app "$HOME/Library/Application Support"/LiveWall*; defaults delete io.github.belhetile.livewall >/dev/null 2>&1; rm -f "$HOME/Library/Preferences/io.github.belhetile.livewall.plist"; }
command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
bash probe/make.sh || exit 1
for case in ${cases:-valid quit kill damaged lost}; do
  clear; began=$(date +%s); python3 scripts/e2e-update.py $case 2>&1 | tail -14; echo "=== $case: exit ${PIPESTATUS[0]}, $(( $(date +%s) - began )) s"
  screencapture -x "$out/offer-$case.png" && sips -Z 900 "$out/offer-$case.png" >/dev/null 2>&1
done
clear