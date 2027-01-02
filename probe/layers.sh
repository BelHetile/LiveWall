#!/bin/bash
# What macOS itself leaves behind when players and their layers come and go, without LiveWall.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
swiftc -O probe/layerleak.swift -o "$run/layerleak" 2>&1 | grep 'error:'
"$run/layerleak" "$run/blue.mp4" 30 2>&1 | cut -c1-300
