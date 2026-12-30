#!/bin/bash
# The new version with the three changes, packed to be tried on another Mac.
set -u
mkdir -p out
git checkout -q -- crates
git apply probe/fix-3.patch || exit 1
if ./scripts/build.sh > out/build.txt 2>&1; then ditto -c -k --keepParent build/LiveWall.app out/LiveWall-fix3.zip; rm out/build.txt; ls -la out; else tail -30 out/build.txt; fi
git checkout -q -- crates
