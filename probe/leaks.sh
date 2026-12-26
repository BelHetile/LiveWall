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
views_now() { echo "  $1: views $(views), web processes $(pgrep -f WebKit.WebContent | wc -l | tr -d ' ')"; }
way() {
  local without="$1"
  echo "=== without $without"
  data="$root/run/data-way-$1"; rm -rf "$data"; start "way-$1-first" --env LIVEWALL_TEST_UNLOCKED=1
  ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
  ctl library add "$root/probe/clock" >/dev/null; local page folder; page=$(kinds web)
  ctl apply --item "$page" --target default >/dev/null; sleep 5; conceal
  [ "$without" = photo ] || { ctl set-property "$page" photo "$root/run/photos/photo 2.png" >/dev/null; sleep 1; }
  folder=$(ctl folder create Vault | of); ctl library move "$page" --folder "$folder" >/dev/null; ctl folder lock "$folder" --locked true >/dev/null; sleep 6
  views_now "in the folder"
  [ "$without" = restart ] || { stop; start "way-$1" --env LIVEWALL_TEST_UNLOCKED=1; sleep 5; conceal; views_now "after a restart"; }
  [ "$without" = move ] || { ctl library move "$page" >/dev/null; sleep 6; views_now "moved back"; }
  [ "$without" = photo ] || { ctl set-property "$page" photo >/dev/null; sleep 1; views_now "without its photo"; }
  [ "$without" = link ] || { out/mouse 0.045 0.508 0.045 0.508 >/dev/null; sleep 5; safari_gone; sleep 1; views_now "after a link"; }
  ctl library remove "$page" >/dev/null; sleep 7; views_now removed; echo "  data left $(stored "$page")"
  local left; left=$(views); [ -n "$left" ] && holders "${2:-25}"
  stop
}
way nothing 110
for one in photo restart move link; do way $one; done