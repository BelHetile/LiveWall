#!/bin/bash
# The programs that draw Workshop scenes off the screen, built to be run on another Mac.
set -u
mkdir -p out
git checkout -q -- crates
cp probe/stills.rs crates/scene/tests/stills.rs
cargo test --locked --release -p livewall-scene --test workshop --test stills --no-run --message-format=json 2> out/we-build.txt |
  python3 -c '
import json, shutil, sys
for line in sys.stdin:
    try: one = json.loads(line)
    except ValueError: continue
    if one.get("reason") == "compiler-artifact" and one.get("executable") and "test" in one["target"]["kind"]:
        shutil.copy(one["executable"], "out/draw-" + one["target"]["name"]); print("built", one["target"]["name"])'
tail -5 out/we-build.txt
rm crates/scene/tests/stills.rs
