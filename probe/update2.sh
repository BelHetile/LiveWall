#!/bin/bash
# The second part: the review after an update, and what is left when an update is interrupted. 2.4.0 to 2.4.1, on a disposable
# Mac, with a test key; the only change of the updater is its switch. A server on this Mac answers in the place of github.com.
source probe/common.sh
prepare
site="$run/site"; web="$run/http.txt"; mkdir -p "$site"; : > "$web"
git checkout -q -- crates; git apply probe/fix-4.patch || exit 1
perl -pi -e 's/PRODUCTION_INSTALL_VERIFIED: bool = false/PRODUCTION_INSTALL_VERIFIED: bool = true/' crates/app/src/updater/activation.rs
grep -n 'VERIFIED: bool' crates/app/src/updater/activation.rs

echo "=== builds and signed feeds"
seed=$(openssl rand -base64 32); other=$(openssl rand -base64 32)
public() { printf '%s' "$1" | /usr/bin/swift scripts/sparkle-public-key.swift; }
build() { # folder version build seed
  LIVEWALL_VERSION=$2 LIVEWALL_BUILD=$3 LIVEWALL_SPARKLE_PUBLIC_KEY=$(public "$4") ./scripts/build.sh > "$run/build.txt" 2>&1 || { tail -30 "$run/build.txt"; exit 1; }
  rm -rf "$run/$1"; mkdir -p "$run/$1"; ditto build/LiveWall.app "$run/$1/LiveWall.app"; echo "$1: $2 ($3)"
}
build from 2.4.0 400 "$seed"; build to 2.4.1 401 "$seed"
dist=$(bash scripts/sparkle.sh prepare)
publish() { # app folder, tag, seed, folder of the site
  mkdir -p "$site/$4"; (cd "$run/$1" && ditto -c -k --norsrc --noextattr --keepParent LiveWall.app "$site/$4/LiveWall-macOS.zip")
  printf '%s' "$3" | python3 scripts/sparkle-appcast.py --app "$run/$1/LiveWall.app" --archive "$site/$4/LiveWall-macOS.zip" --output "$site/$4/appcast.xml" --tag "$2" --sign-tool "$dist/bin/sign_update"
}
publish to v2.4.1 "$seed" v2.4.1
mkdir -p "$site/damaged"; cp "$site/v2.4.1/appcast.xml" "$site/damaged/"
python3 - "$site/v2.4.1/LiveWall-macOS.zip" "$site/damaged/LiveWall-macOS.zip" <<'PY'
import sys
data = bytearray(open(sys.argv[1], "rb").read()); middle = len(data) // 2
for place in range(middle, middle + 64): data[place] ^= 0xff
open(sys.argv[2], "wb").write(data)
PY
# "latest" names the folder that is served; the links inside the feeds always name v2.4.1.
serve() { echo "$1" > "$site/latest"; [ "$1" = v2.4.1 ] || [ "$1" = v2.3.9 ] || { rm -rf "$site/kept"; mv "$site/v2.4.1" "$site/kept"; cp -R "$site/$1" "$site/v2.4.1"; }; }
unserve() { [ -d "$site/kept" ] && { rm -rf "$site/v2.4.1"; mv "$site/kept" "$site/v2.4.1"; }; rm -f "$site/slow"; echo v2.4.1 > "$site/latest"; }
unserve

echo "=== a server in the place of github.com"
keys="$run/keys"; mkdir -p "$keys"
printf '[req]\ndistinguished_name=dn\nprompt=no\nx509_extensions=ext\n[dn]\nCN=LiveWall probe\n[ext]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n' > "$keys/ca.cnf"
printf '[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nCN=github.com\n[ext]\nsubjectAltName=DNS:github.com,DNS:release-assets.githubusercontent.com\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' > "$keys/leaf.cnf"
openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 30 -keyout "$keys/ca.key" -out "$keys/ca.pem" -config "$keys/ca.cnf" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout "$keys/leaf.key" -out "$keys/leaf.csr" -config "$keys/leaf.cnf" 2>/dev/null
openssl x509 -req -sha256 -in "$keys/leaf.csr" -CA "$keys/ca.pem" -CAkey "$keys/ca.key" -CAcreateserial -days 30 -extfile "$keys/leaf.cnf" -extensions ext -out "$keys/leaf.pem" 2>/dev/null
sudo security authorizationdb write com.apple.trust-settings.admin allow >/dev/null 2>&1
sudo security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain "$keys/ca.pem" && echo "certificate trusted"
sudo cp /etc/hosts "$run/hosts"
online() { sudo python3 probe/serve.py "$site" "$web" "$keys/leaf.pem" "$keys/leaf.key" > "$run/server.txt" 2>&1 & sleep 2; }
offline() { sudo pkill -f probe/serve.py; sleep 1; }
restore() { offline; sudo cp "$run/hosts" /etc/hosts; git checkout -q -- crates; }
trap restore EXIT
printf '127.0.0.1 github.com release-assets.githubusercontent.com\n::1 github.com release-assets.githubusercontent.com\n' | sudo tee -a /etc/hosts >/dev/null
sudo dscacheutil -flushcache; sudo killall -HUP mDNSResponder; online; cat "$run/server.txt"
echo "the feed through the system: $(nscurl https://github.com/BelHetile/LiveWall/releases/latest/download/appcast.xml 2>&1 | grep -E 'shortVersion|error|Error' | head -3)"

texts() { perl -e 'alarm 25; exec @ARGV' osascript probe/texts.applescript 2>&1; }
# A button that opens a window of its own does not answer until that window is closed, so nothing waits for it.
push() { (perl -e 'alarm 12; exec @ARGV' osascript probe/texts.applescript "$1" > "$run/push.txt" 2>&1 &); sleep "${2:-2}"; echo "  > $1: $(cat "$run/push.txt")"; }
await() { local seen=""; for _ in $(seq "${2:-20}"); do seen=$(texts); echo "$seen" | grep -qE "$1" && { echo "$seen" | grep -E "$1" | cut -c1-600 | sed 's/^/  /'; return 0; }; sleep 1; done; echo "  NOT SEEN ($1), but: $(echo "$seen" | cut -c1-500)"; return 1; }
version() { plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist" 2>&1; }
minutes=10
state() {
  minutes=$((minutes + 1))
  echo "  state: installed $(version), process $(pid), $(ctl library list | json "len(data['items'])") wallpapers, now $(now), screen $(look)"
  echo "  a change of the settings: $(ctl settings set "{\"rotate_minutes\":$minutes}" | head -c 230)"
}
ask() {
  osascript -e 'tell application "System Events" to set frontmost of process "LiveWall" to true' 2>&1; sleep 1
  (perl -e 'alarm 12; exec @ARGV' osascript -e 'tell application "System Events" to tell process "LiveWall" to click menu item 2 of menu 1 of menu bar item 2 of menu bar 1' > "$run/ask.txt" 2>&1 &); sleep 2
  echo "  asked for an update: $(cut -c1-200 "$run/ask.txt")"
}
begin() {
  echo; echo "################ $1"; pgrep -x LiveWall >/dev/null && stop; pkill -f Updater.app; pkill -x Autoupdate; use from; fresh; unserve; : > "$web"
  start; sleep 4; ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"pause_when_maximized":false,"stop_after_seconds":0}' >/dev/null
  ctl library add "$run/green.png" "$run/blue.mp4" >/dev/null; sleep 2; ctl apply --item "$(titled "${2:-blue}")" --target default >/dev/null; sleep 3
}
reopen() { stop; sleep 1; start; sleep 5; echo "  after quitting and opening again:"; state; }
requests() { echo "  requests: $(cut -d' ' -f2- "$web" | tr '\n' ';' | cut -c1-900)"; }

# "open" right after a quit can wake the process that is already gone, so it is tried again.
start() {
  for try in 1 2 3; do
    open "$app"; for _ in $(seq 20); do ctl status >/dev/null && return; sleep 0.5; done
    echo "  (open number $try: process '$(pid)', $(ctl status | head -c 100))"
  done
  echo "LiveWall did not start"; log show --last 1m --style compact --predicate 'process == "LiveWall" OR eventMessage CONTAINS "LiveWall"' | tail -30 | cut -c1-260
}
state() {
  minutes=$((minutes + 1)); local answer; answer=$(ctl settings set "{\"rotate_minutes\":$minutes}" | head -c 230)
  case "$answer" in *'"status":"ok"'*) answer=accepted ;; esac
  echo "  state: installed $(version), process $(pid), $(ctl library list | json "len(data['items'])") wallpapers, now $(now), screen $(look); a change: $answer; the hold: $([ -e "$support/update-installation.json" ] && echo there || echo none)"
}
settings() { osascript -e 'tell application "System Events" to set frontmost of process "LiveWall" to true' 2>&1; press 'keystroke "," using command down' >/dev/null; sleep 3; }
deep() { perl -e 'alarm 60; exec @ARGV' osascript probe/deep.applescript "$@" > "$run/deep.txt" 2>&1; echo "  in Settings: $(cat "$run/deep.txt")"; }
arrive() { local began; began=$(date +%s); for _ in $(seq 240); do [ "$(version)" = 2.4.1 ] && [ -n "$(pid)" ] && [ "$(pid)" != "$old" ] && break; sleep 0.5; done; echo "  after $(( $(date +%s) - began )) s: installed $(version), process $old became $(pid)"; }
agree() { ask; await 'Install Update' 30 >/dev/null; push "Install Update"; await 'restart now' 15 >/dev/null; old=$(pid); push "Install & Restart Now" "$1"; }
repair() {
  echo "--- the new version put over it by hand"; stop; use to; start; sleep 6; state; settings; deep "Review Update Recovery" look
  echo "--- update-installation.json removed by hand"; stop; rm -f "$support/update-installation.json"; start; sleep 6; state
}
automatic() { stop; defaults write io.github.belhetile.livewall SUEnableAutomaticChecks -bool true; defaults write io.github.belhetile.livewall SULastCheckTime -date '2026-01-01 00:00:00 +0000'; : > "$web"; start; for _ in $(seq 60); do [ -s "$web" ] && break; sleep 2; done; sleep 8; requests; }

begin "1. an ordinary update, then the review"
state; agree 0; arrive; sleep 8; state; settings
deep "Review Update Recovery"; await 'Verify and Resume' 10; shot again-1-review; push "Verify and Resume" 4; echo "  windows: $(texts | cut -c1-900)"; shot again-2-reviewed
push OK; deep "Quit and Reopen" look; state; reopen; ask; await 'up to date' 20; push OK

begin "2. the app falls during the download"; touch "$site/slow"
agree 6; echo "  windows: $(texts | cut -c1-200)"; pkill -9 -x LiveWall; sleep 4; rm -f "$site/slow"
start; sleep 6; echo "  opened again:"; state; settings; deep "Review Update Recovery" look; shot again-3-crash; ask; reopen; repair

begin "3. Command-Q during the download"; touch "$site/slow"
agree 6; press 'keystroke "q" using command down' >/dev/null; sleep 5; echo "  after Command-Q: process '$(pid)', windows: $(texts | cut -c1-300)"; pgrep -x LiveWall >/dev/null && stop; rm -f "$site/slow"
start; sleep 6; echo "  opened again:"; state; settings; deep "Review Update Recovery" look

begin "4. the connection is lost during the download"; touch "$site/slow"
agree 6; offline; sleep 10; echo "  windows: $(texts | cut -c1-500)"; for b in "Cancel Update" OK; do push "$b"; done; state; online; reopen

begin "5. a damaged archive, then a repair"; serve damaged
agree 15; echo "  windows: $(texts | cut -c1-300)"; push "Cancel Update"; echo "  windows: $(texts | cut -c1-500)"; push OK; state; reopen; settings; deep "Review Update Recovery" look; shot again-4-damaged; repair

begin "6. the automatic check"; automatic
echo "  LiveWall in front: $(texts | cut -c1-500)"; shot again-5-automatic; open -a Finder; sleep 4; echo "  another program in front: $(texts | cut -c1-500)"; shot again-6-other
open "$app"; sleep 4; echo "  LiveWall in front again: $(texts | cut -c1-500)"; shot again-7-back; old=$(pid)
push "Install Update"; push "Install & Restart Now" 0; arrive; sleep 6; state

begin "7. the automatic check without a Dock icon and without the library"; ctl settings set '{"dock_icon":false,"open_library_at_launch":false}' >/dev/null; automatic
echo "  windows: $(texts | cut -c1-500)"; shot again-8-menu-bar; open -a Finder; sleep 60; echo "  a minute later: $(texts | cut -c1-500)"; shot again-9-minute
stop; unserve
echo "=== log"; log show --last 40m --info --style compact --predicate 'process == "LiveWall" AND (subsystem CONTAINS "parkle" OR subsystem == "io.github.belhetile.livewall" OR eventMessage CONTAINS "gentle")' | tail -60 | cut -c1-330; ls ~/Library/Logs/DiagnosticReports 2>/dev/null | grep -i livewall
