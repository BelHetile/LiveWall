#!/bin/bash
# The new check of the installed app, as the workflow runs it.
set -u
command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
rm -rf /Applications/LiveWall.app "$HOME/Library/Application Support/LiveWall" "$HOME/Library/Preferences/io.github.belhetile.livewall.plist"
began=$(date +%s); python3 scripts/e2e-desktop.py desktop 2>&1 | tail -40; echo "exit ${PIPESTATUS[0]}, $(( $(date +%s) - began )) s"
pkill -9 -x LiveWall; rm -rf /Applications/LiveWall.app
mkdir -p out; for one in "${RUNNER_TEMP:-/tmp}"/livewall-e2e-*/screen.png; do cp "$one" "out/installed-$(basename "$(dirname "$one")").png"; done; screencapture -x out/installed-now.png