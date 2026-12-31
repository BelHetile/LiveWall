#!/bin/bash
# Builds the present tree once and keeps the app as the version "fixed".
set -u
mkdir -p run out
[ -e run/fixed/LiveWall.app ] && exit 0
began=$(date +%s)
if ./scripts/build.sh > out/build-fixed.txt 2>&1; then
  mkdir -p run/fixed; ditto build/LiveWall.app run/fixed/LiveWall.app
  echo "fixed built in $(( $(date +%s) - began )) s"; rm -f out/build-fixed.txt
else
  echo "fixed was not built"; tail -30 out/build-fixed.txt; exit 1
fi
