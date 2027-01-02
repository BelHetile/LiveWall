#!/bin/bash
# Whether a page is seen while it fades in, and whether it draws while nobody can see it. No app is needed.
mkdir -p run out
for one in pagefade seen; do swiftc -O probe/$one.swift -o run/$one 2>&1 | grep error; done
osascript -e 'tell application "System Events" to set visible of (every process whose visible is true and name is not "Finder") to false' >/dev/null 2>&1
echo "=== fade"; run/pagefade; echo "=== seen"; run/seen
