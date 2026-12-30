#!/bin/bash
# Runs the named scripts one after another, each with an output file of its own.
set -u
mkdir -p out run
for step in "$@"; do
  echo "######## $step, $(date +%T)"
  bash "probe/$step.sh" 2>&1 | tee "out/$step.txt"
done
echo "######## done, $(date +%T)"
