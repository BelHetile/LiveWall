#!/bin/bash
# Sourced by scenario.sh: how many pages are alive after each step, with and without ending them at once.
alive() {
  local seen; seen=$(sudo heap "$(pid)" 2>/dev/null | grep -E ' (WKWebView|WKWebViewConfiguration|WKNavigationAction|WKFrameInfo) ' | awk '{ print $4 "=" $1 }' | tr '\n' ' ')
  echo "  $1: $seen| web processes $(pgrep -f WebKit.WebContent | wc -l | tr -d ' ')"
}
stored() { find ~/Library/WebKit -maxdepth 4 -iname "*$1*" 2>/dev/null | wc -l | tr -d ' '; }
pages() {
  echo "=== pages, $1"
  data="$root/run/data-pages-$1"; rm -rf "$data"; start "pages-$1-lock" "${@:2}"
  ctl settings set '{"scenes":{"listen":false},"muted":true,"stop_after_seconds":5,"transition":{"kind":"none"}}' >/dev/null
  ctl library add "$root/probe/clock" "$root/run/pics/1.png" >/dev/null
  local page picture vault; page=$(kinds web); picture=$(kinds image)
  vault=$(ctl folder create Vault | of); ctl folder lock "$vault" --locked true >/dev/null; stop
  start "pages-$1" --env LIVEWALL_TEST_UNLOCKED=1 "${@:2}"; sleep 2; conceal; alive "nothing shown"
  ctl apply --item "$page" --target default >/dev/null; sleep 5; alive "shown"
  ctl apply --item "$picture" --target default >/dev/null; sleep 4; alive "replaced by a picture"
  ctl apply --item "$page" --target default >/dev/null; sleep 5; alive "shown again"
  ctl pause >/dev/null; sleep 9; alive "paused and unloaded"; ctl resume >/dev/null; sleep 5; alive "resumed"
  ctl library move "$page" --folder "$vault" >/dev/null; sleep 5; alive "moved to a private folder"
  ctl library move "$page" >/dev/null; sleep 5; alive "moved back"
  out/mouse 0.045 0.508 0.045 0.508 >/dev/null; sleep 5; osascript -e 'tell application "Safari" to quit' >/dev/null 2>&1; sleep 4; alive "after a link"
  ctl library remove "$page" >/dev/null; sleep 5; alive "removed"; echo "  its data after 5 s: $(stored "$page")"; sleep 12; echo "  its data after 17 s: $(stored "$page")"
  stop
}
pages ended
pages kept --env LW_PROBE_KEEP=1