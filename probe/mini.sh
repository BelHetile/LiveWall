#!/bin/bash
# What the Dock shows for a minimized window whose content or picture changes.
set -u
mkdir -p out run
swiftc -O probe/mini.swift -o run/mini 2>&1 | grep error
run/mini "$PWD/out"
ls out | grep mini
