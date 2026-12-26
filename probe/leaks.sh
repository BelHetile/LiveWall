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
way() {
  echo "=== $1"
  data="$root/run/data-way-$1"; rm -rf "$data"; start "way-$1"
  ctl settings set '{"scenes":{"listen":false},"muted":true}' >/dev/null
  ctl library add "$root/probe/clock" "$root/run/pics/1.png" >/dev/null; local page picture; page=$(kinds web); picture=$(kinds image)
  ctl apply --item "$page" --target default >/dev/null; sleep 5; conceal
  case $1 in
    plain) ;;
    button) out/mouse 0.097 0.424 0.097 0.424 >/dev/null; sleep 1;;
    link) out/mouse 0.045 0.508 0.045 0.508 >/dev/null; sleep 5; safari_gone; sleep 1;;
    link-slow) out/mouse 0.045 0.508 0.045 0.508 >/dev/null; sleep 5; safari_gone; sleep 6;;
    covered) open -a Safari; sleep 5; safari_gone; sleep 1;;
    paused|replaced) ctl pause >/dev/null; sleep 4; ctl resume >/dev/null; sleep 1;;
  esac
  if [ "$1" = replaced ]; then ctl apply --item "$picture" --target default >/dev/null; else ctl library remove "$page" >/dev/null; fi
  sleep 7; local left; left=$(views)
  echo "  views left ${left:-0}, web processes $(pgrep -f WebKit.WebContent | wc -l | tr -d ' '), data left $(stored "$page")"
  [ -n "$left" ] && holders 70
  stop
}
for one in plain button link link-slow covered paused replaced; do way $one; done