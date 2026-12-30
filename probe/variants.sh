#!/bin/bash
# The new version with one, two and three small changes, to see what stands between it and a wallpaper.
set -u
mkdir -p run out
frameworks="-framework AppKit -framework ColorSync -framework CoreGraphics -framework ImageIO -framework Security"
server=$(pgrep -x WindowServer)
ask() { clang -fobjc-arc -w $frameworks probe/raw.m crates/app/src/platform/default_screen.m -o "run/raw-$1" 2>&1 | grep error; echo "answer of macOS, $1: $("run/raw-$1" "$server" | sed -E 's/"boot":"[^"]*"/"boot":"-"/')"; }
git checkout -q -- crates; ask new
for n in 1 2 3; do
  git checkout -q -- crates; git apply "probe/fix-$n.patch" || echo "fix $n does not apply"
  [ $n = 3 ] || ask "fix$n"
  began=$(date +%s)
  if ./scripts/build.sh > "out/build-$n.txt" 2>&1; then
    mkdir -p "run/fix$n"; ditto build/LiveWall.app "run/fix$n/LiveWall.app"; echo "fix$n built in $(( $(date +%s) - began )) s"; rm -f "out/build-$n.txt"
  else echo "fix$n was not built"; tail -20 "out/build-$n.txt"; fi
done
git checkout -q -- crates
