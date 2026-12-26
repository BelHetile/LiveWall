#!/bin/bash
# Sourced by scenario.sh: which ways of taking a page away leave it in the memory, and who holds it.
press() { osascript -e "tell application \"System Events\" to $1" >/dev/null 2>&1; }
stored() { find ~/Library/WebKit -maxdepth 4 -iname "*$1*" 2>/dev/null | wc -l | tr -d ' '; }
views() { sudo heap "$(pid)" 2>/dev/null | awk '$4 == "WKWebView" { print $1 }' | head -1; }
safari_gone() { osascript -e 'tell application "Safari" to quit' >/dev/null 2>&1; }
holders() {
  local where; where=$(sudo heap --addresses=WKWebView "$(pid)" 2>/dev/null | grep -E '0x[0-9a-f]+: *WKWebView' | grep -oE '0x[0-9a-f]+' | head -1)
  echo "  held at ${where:-nowhere}"; [ -z "$where" ] && { sudo heap --addresses=WKWebView "$(pid)" 2>/dev/null | grep 0x | head -5; return; }
  sudo leaks --trace="$where" "$(pid)" 2>/dev/null | grep -v -E '^(Process|Path|Load|Identifier|Version|Code|Platform|Parent|Date|Launch|OS|Report|Analysis|Physical|Idle)' | cut -c1-230 | head -${1:-70}
}
boot() {
  echo "=== a page that is there from the start: $1"
  data="$root/run/data-boot"; rm -rf "$data"; start "boot-$1-first"
  ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
  ctl library add "$root/probe/clock" >/dev/null; local page; page=$(kinds web); ctl apply --item "$page" --target default >/dev/null; sleep 4; stop
  start "boot-$1" "${@:2}"; sleep 6; conceal; shot "boot-$1"; echo "  after the start: views $(views)"
  ctl library remove "$page" >/dev/null; sleep 7; local left; left=$(views)
  echo "  removed: views ${left:-0}, web processes $(pgrep -f WebKit.WebContent | wc -l | tr -d ' '), data left $(stored "$page")"
  [ -n "$left" ] && holders 14
  stop
}
boot now --env LW_PROBE_OPEN=now
boot turn
boot turn-kept --env LW_PROBE_KEEP=1
boot later --env LW_PROBE_OPEN=later