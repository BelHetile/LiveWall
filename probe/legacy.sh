#!/bin/bash
# The new check of an upgrade from the published 2.3.0, all cases on one Mac with a clean start for each.
source probe/common.sh
prepare
press 'tell application process "Finder" to click (first button of every window whose subrole is "AXCloseButton")' >/dev/null
old=$(cd "$run/old/LiveWall.app" && pwd -P)
clear() { pkill -9 -x LiveWall; sleep 1; rm -rf /Applications/LiveWall*.app "$HOME/Library/Application Support"/LiveWall* "$HOME/Library/Caches/io.github.belhetile.livewall"; defaults delete io.github.belhetile.livewall >/dev/null 2>&1; rm -f "$HOME/Library/Preferences/io.github.belhetile.livewall.plist"; }
for case in ${cases:-quit kill video empty damaged linked}; do
  clear; began=$(date +%s); python3 scripts/e2e-desktop.py upgrade --old-app "$old" --case $case 2>&1 | tail -12; echo "=== $case: exit ${PIPESTATUS[0]}, $(( $(date +%s) - began )) s"
  screencapture -x "$out/legacy-$case.png" && sips -Z 900 "$out/legacy-$case.png" >/dev/null 2>&1
done
clear