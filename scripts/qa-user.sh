#!/bin/bash
# Smoke-check the built bundle, or walk a tester through a real UI persistence test.
# No install, Accessibility permission, mocked AppKit window or real Steam account required.
set -euo pipefail

case "${1:-}" in
  '') interactive=0 ;;
  --interactive) interactive=1 ;;
  -h|--help) echo "Usage: bash scripts/qa-user.sh [--interactive]"; exit 0 ;;
  *) echo "Unknown option: $1" >&2; exit 64 ;;
esac
[[ $# -le 1 ]] || { echo "Too many arguments" >&2; exit 64; }
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || {
  echo "Requires a logged-in Apple Silicon Mac (macOS 15+)." >&2; exit 1;
}
(( $(sw_vers -productVersion | cut -d. -f1) >= 15 )) || { echo "Requires macOS 15+" >&2; exit 1; }
[[ "$(stat -f %Su /dev/console)" == "$(id -un)" ]] || { echo "Run inside the logged-in desktop session." >&2; exit 1; }
if pgrep -u "$(id -u)" -x LiveWall >/dev/null; then
  echo "Quit your existing LiveWall first. This test will not stop it." >&2; exit 1
fi
if [[ $interactive == 1 && ! -t 0 ]]; then echo "--interactive needs a terminal." >&2; exit 1; fi

cd "$(dirname "$0")/.."
bin="$PWD/build/LiveWall.app/Contents/MacOS"
[[ -x "$bin/LiveWall" && -x "$bin/lwctl" ]] || {
  echo "Build this checkout first: bash scripts/build.sh (do not use --install)." >&2; exit 1;
}
umask 077
profile=$(mktemp -d /tmp/lwqa.XXXXXXXX)
export LIVEWALL_DATA_DIR="$profile/data" LIVEWALL_SOCKET="$profile/ipc.sock" LW_UI_WINDOW_FILE="$profile/window-id"
unset LW_UI_SETTINGS LW_UI_SCOPE LW_UI_FOLDER LW_UI_SEARCH LW_UI_SELECT LW_UI_SIZE LIVEWALL_TEST_UNLOCKED
pid=''
ctl() { "$bin/lwctl" --json "$@"; }
stop_app() {
  [[ -n "$pid" ]] || return 0
  if kill -0 "$pid" 2>/dev/null; then
    # Signal only the process this script launched. LiveWall handles SIGTERM as a normal quit.
    kill -TERM "$pid" 2>/dev/null || true
    for _ in {1..100}; do kill -0 "$pid" 2>/dev/null || break; sleep 0.1; done
    if kill -0 "$pid" 2>/dev/null; then
      echo "Test app PID $pid did not quit. Retaining $profile; close it normally." >&2
      return 1
    fi
  fi
  wait "$pid" 2>/dev/null || true
  pid=''
}
finish() {
  result=$?
  trap - EXIT INT TERM
  stop_app || exit 1
  if [[ $result == 0 && "$profile" == /tmp/lwqa.???????? ]]; then
    rm -rf -- "$profile"
  else
    echo "Temporary QA profile and diagnostic log: $profile" >&2
  fi
  exit "$result"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
start_app() {
  local expect_visible_window=${1:-1}
  rm -f -- "$LW_UI_WINDOW_FILE"
  "$bin/LiveWall" >>"$profile/app.log" 2>&1 & pid=$!
  for _ in {1..200}; do
    kill -0 "$pid" 2>/dev/null || { echo "LiveWall exited during launch." >&2; return 1; }
    if [[ -S "$LIVEWALL_SOCKET" && -s "$LW_UI_WINDOW_FILE" ]] && ctl status >"$profile/status.json"; then
      [[ "$expect_visible_window" == 0 || "$(cat "$LW_UI_WINDOW_FILE")" =~ ^[1-9][0-9]*$ ]] || { echo "Invalid AppKit window number." >&2; return 1; }
      return 0
    fi
    sleep 0.1
  done
  echo "No AppKit window/IPC readiness after 20 seconds." >&2; return 1
}
assert_start_setting() {
  ctl settings get >"$profile/settings.json"
  # plutil is a macOS system tool and reads JSON booleans as true/false.
  local value
  value=$(plutil -extract data.open_library_at_launch raw -o - "$profile/settings.json")
  [[ "$value" == "$1" ]] || { echo "Expected Open Library at Launch=$1, got $value." >&2; return 1; }
}

echo "Temporary profile: $profile"
start_app
assert_start_setting true
ctl library list >"$profile/library.json"
[[ "$(plutil -extract data.items raw -o - "$profile/library.json")" == 0 ]] || {
  echo "Expected an empty first-launch library." >&2; exit 1;
}
echo "PASS fresh default settings, empty library, AppKit window number, and isolated IPC."

if [[ $interactive == 1 ]]; then
  echo "In the running app, click Settings > General > Open Library at Launch OFF."
  IFS= read -r -p "Press Return when the switch is off: " _
  assert_start_setting false
  stop_app
  start_app 0 # Library intentionally hidden on relaunch.
  assert_start_setting false
  echo "PASS: the click changed settings, and the change survived a full restart."
  echo "Use the menu bar item to open the library again. Walk through .github/QA_USER.md now."
  IFS= read -r -p "When finished, press Return here to quit only the QA instance: " _
fi
