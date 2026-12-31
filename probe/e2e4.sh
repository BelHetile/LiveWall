#!/bin/bash
# The suites in which the app fell, with the small changes.
set -u
git checkout -q -- crates
git apply probe/fix-4.patch || exit 1
bash probe/e2e.sh
