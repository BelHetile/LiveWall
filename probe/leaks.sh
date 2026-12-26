#!/bin/bash
# Sourced by scenario.sh: the steps after which the data of a removed page stayed, with and without ending it at once.
alive() {
  local seen; seen=$(sudo heap "$(pid)" 2>/dev/null | grep -E 'WKWebView|WebPageProxy|WebsiteDataStore|WebProcessProxy' | awk '{ print $4 "=" $1 }' | tr '\n' ' ')
  echo "  $1: $seen| web processes $(pgrep -f WebKit.WebContent | wc -l | tr -d ' ')"
}
stored() { find ~/Library/WebKit -maxdepth 4 -iname "*$1*" 2>/dev/null | wc -l | tr -d ' '; }
pages() {
  echo "=== a removed page, $1"
  data="$root/run/data-pages-$1"; rm -rf "$data"; start "pages-$1-first" --env LIVEWALL_TEST_UNLOCKED=1 "${@:2}"
  ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
  ctl library add "$root/probe/clock" >/dev/null; local page folder; page=$(kinds web)
  ctl apply --item "$page" --target default >/dev/null; sleep 5; conceal
  ctl set-property "$page" photo "$root/run/photos/photo 2.png" >/dev/null; sleep 1
  folder=$(ctl folder create Vault | of); ctl library move "$page" --folder "$folder" >/dev/null; ctl folder lock "$folder" --locked true >/dev/null; sleep 6
  stop; start "pages-$1" --env LIVEWALL_TEST_UNLOCKED=1 "${@:2}"; sleep 5; conceal
  ctl library move "$page" >/dev/null; sleep 6
  ctl set-property "$page" photo >/dev/null; sleep 1
  out/mouse 0.045 0.508 0.045 0.508 >/dev/null; sleep 5; echo "  in front: $(front)"
  osascript -e 'tell application "Safari" to quit' >/dev/null 2>&1; sleep 1; echo "  its data before: $(stored "$page")"
  ctl library remove "$page" >/dev/null; sleep 2; alive "2 s after"; sleep 3; echo "  its data after 5 s or more: $(stored "$page")"
  sleep 15; echo "  after 20 s: $(stored "$page")"; alive "after 20 s"; sleep 35; echo "  after 60 s: $(stored "$page")"
  stop
}
pages kept --env LW_PROBE_KEEP=1
pages ended