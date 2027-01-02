#!/bin/bash
# The colored buttons of macOS 15 in a window behind another one.
mkdir -p out run; swiftc -O probe/plus.swift -o run/plus 2>&1 | grep error; run/plus; ls out
