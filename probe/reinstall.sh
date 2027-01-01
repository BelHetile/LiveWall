#!/bin/bash
# The installer on a Mac where 2.3.0 runs, is closed, or has crashed; and the offline checks of the release.
source probe/common.sh
prepare
echo "=== offline checks"
bash scripts/test-install.sh 2>&1 | tail -3
bash scripts/assert-production-updater.sh 2>&1 | tail -3; ruby scripts/test-release-policy.rb 2>&1 | tail -4
PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-release-package-layout.py 2>&1 | tail -4; python3 -B scripts/e2e-contract-test.py 2>&1 | tail -4
command -v node >/dev/null && node --expose-gc --test crates/scene/tests/web_audio.cjs 2>&1 | grep -E '^# (pass|fail)'
bash probe/make.sh || exit 1
swiftc -O probe/pics.swift -o "$run/pics" 2>&1 | grep error
trash() { ls "$HOME/.Trash" 2>&1 | grep -i livewall | tr '\n' ' '; }
say_() { echo "$1: screen $(look); windows $(windows); macOS keeps $("$run/pics"); now $(now)"; }
quiet='{"optimize_on_import":false,"open_library_at_launch":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true}'
"$run/look" >/dev/null; press 'set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null
echo "before everything: $(look); $("$run/pics")"
for state in running closed crashed; do
  echo; echo "################ 2.3.0 $state"
  use old; fresh; rm -rf "$HOME/.Trash"/LiveWall*; start; sleep 2; ctl settings set "$quiet" >/dev/null
  ctl library add "$run"/{green,red}.png "$run"/{blue,gold}.mp4 >/dev/null; sleep 3; ctl apply --item "$(titled blue)" --target default >/dev/null; sleep 5; say_ "2.3.0"
  case $state in closed) stop; sleep 1;; crashed) pkill -9 -x LiveWall; sleep 1;; esac
  before=$(cd "$support" && find Wallpapers -type f -exec shasum {} + | sort | shasum)
  began=$(date +%s); ./scripts/build.sh --install > "$out/install-$state.txt" 2>&1; echo "installer: exit $?, $(( $(date +%s) - began )) s, $(tail -1 "$out/install-$state.txt")"
  sleep 5; conceal; say_ "$(defaults read "$app/Contents/Info" CFBundleShortVersionString)"
  echo "wallpapers unchanged: $([ "$before" = "$(cd "$support" && find Wallpapers -type f -exec shasum {} + | sort | shasum)" ] && echo yes || echo NO); Trash: $(trash); left in Applications: $(ls -A /Applications | grep -i livewall | tr '\n' ' ')"
  echo "titles: $(ctl library list | json "sorted(i['title'] for i in data['items'])")"
  began=$(date +%s); ./scripts/build.sh --install > "$out/install-again.txt" 2>&1; echo "once more over itself: exit $?, $(( $(date +%s) - began )) s"; sleep 4; conceal; say_ "again"
  stop; sleep 1; say_ "after quitting"
done
rm -rf "$app"; fresh