#!/bin/bash
# Sourced by scenario.sh: scenes before and after they learned to rest.
seconds() { for one in $1; do ps -o cputime= -p "$one" 2>/dev/null; done | awk '{ n=split($1, p, ":"); s=0; for (i=1;i<=n;i++) s=s*60+p[i]; total+=s } END { printf "%.2f", total }'; }
less() { echo "$1 $2" | awk '{ printf "%.2f", $1 - $2 }'; }
before=2f2c087e; full=$(git ls-remote origin refs/heads/feat/wallpaper-engine | cut -f1)
git fetch -q --unshallow origin 2>/dev/null; git fetch -q origin feat/wallpaper-engine 2>/dev/null
git worktree add -q --detach run/before-src 2f2c087 || echo "no old version"
mkdir -p crates/scene/examples run/before-src/crates/scene/examples
sed 's/DRAW/redraw/' probe/bench.rs > crates/scene/examples/bench.rs; sed 's/DRAW/draw/' probe/bench.rs > run/before-src/crates/scene/examples/bench.rs
# Two copies of one workspace must not share a target folder: cargo takes the library of one for that of the other.
(cd run/before-src && CARGO_TARGET_DIR="$root/target/old" cargo build --release --locked -p livewall-scene --example bench 2>&1 | tail -1); cp target/old/release/examples/bench run/bench-before
cargo build --release --locked -p livewall-scene --example bench 2>&1 | tail -1; cp target/release/examples/bench run/bench-after
for one in before after; do echo "bench-$one knows the new way: $(strings run/bench-$one | grep -c 'a shader with so many numbers')"; done
for turn in 1 2; do for one in before after; do echo "=== scenes $one"; run/bench-$one; done; done
run/bench-after "$root/run/still-scene"
(cd run/before-src && CARGO_TARGET_DIR="$root/target/old" cargo build --locked -p livewall --bin LiveWall 2>&1 | tail -1)
mkdir -p run/before; cp -R "$app" run/before/LiveWall.app; cp target/old/debug/LiveWall run/before/LiveWall.app/Contents/MacOS/LiveWall
codesign --force --sign - run/before/LiveWall.app 2>/dev/null
new="$app"
for one in before after; do
  echo "=== the desktop with a scene at rest, $one"
  if [ $one = before ]; then app="$root/run/before/LiveWall.app"; else app="$new"; fi
  data="$root/run/data-rest-$one"; rm -rf "$data"; start "rest-$one"
  ctl workshop files --folder "$root/run/engine" >/dev/null
  ctl settings set '{"scenes":{"listen":false},"muted":true,"transition":{"kind":"none"}}' >/dev/null
  ctl library add "$root/run/still-scene" >/dev/null; ctl apply --item "$(kinds scene)" --target default >/dev/null; sleep 10; conceal; sleep 2; shot "rest-$one"
  server=$(pgrep -x WindowServer | head -1)
  for turn in 1 2; do
    a=$(seconds "$(pid)"); b=$(seconds "$server"); sleep 15
    echo "  in 15 s: LiveWall $(less "$(seconds "$(pid)")" "$a") s, the system that draws the screen $(less "$(seconds "$server")" "$b") s"
  done
  stop
done
app="$new"