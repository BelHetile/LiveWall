#!/bin/bash
# Sourced by scenario.sh: the same steps in the version before the review and in the new one.
seconds() { for one in $1; do ps -o cputime= -p "$one" 2>/dev/null; done | awk '{ n=split($1, p, ":"); s=0; for (i=1;i<=n;i++) s=s*60+p[i]; total+=s } END { printf "%.2f", total }'; }
less() { echo "$1 $2" | awk '{ printf "%.2f", $1 - $2 }'; }
press() { osascript -e "tell application \"System Events\" to $1" >/dev/null 2>&1; }
many() {
  app="$2"; data="$root/run/data-many-$1-$3"; rm -rf "$data"; start "many-$1-$3"
  ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false}}' >/dev/null
  ctl library add "$root/run/pics/1.png" >/dev/null; ctl apply --item "$(kinds image)" --target default >/dev/null; sleep 1
  ctl library add "$root"/run/many/*.png >/dev/null; sleep 10
  for state in open closed; do
    if [ $state = open ]; then open "$app"; sleep 3; else press 'set frontmost of process "LiveWall" to true'; sleep 1; press 'keystroke "w" using command down'; sleep 3; fi
    [ "$3" = 1 ] && shot "many-$1-$state"
    [ "$3" = 3 ] && { sample "$(pid)" 5 5 -mayDie -file "$out/sample-$1-$state.txt" >/dev/null 2>&1 & }
    local a; a=$(seconds "$(pid)"); for _ in $(seq 100); do ctl toggle-pause >/dev/null; done; sleep 2
    echo "$1, $(ls "$data/Wallpapers" | wc -l | tr -d ' ') wallpapers, 100 pauses, library $state: $(less "$(seconds "$(pid)")" "$a") s"
  done
  stop
}
mkdir -p run/many; for n in $(seq 140); do cp probe/clock/preview.png "run/many/m$n.png"; done
new="$app"; kept="$data"
git fetch -q --depth 1 origin 4195c2769401072ccc664ac092aca21f5d85f87d && git worktree add -q --detach run/old 4195c2769401072ccc664ac092aca21f5d85f87d
(cd run/old && CARGO_TARGET_DIR="$root/target/old" cargo build --locked --features livewall/test-support --bin LiveWall --bin lwctl 2>&1 | tail -1)
mkdir -p run/before; cp -R "$new" run/before/LiveWall.app
cp target/old/debug/LiveWall target/old/debug/lwctl run/before/LiveWall.app/Contents/MacOS/
codesign --force --sign - run/before/LiveWall.app/Contents/MacOS/lwctl; codesign --force --sign - run/before/LiveWall.app
echo "=== a library of 141"
for turn in 1 2 3; do many old "$root/run/before/LiveWall.app" $turn; many new "$new" $turn; done
app="$new"; data="$kept"