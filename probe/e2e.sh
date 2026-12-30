#!/bin/bash
# The end-to-end suites in which the app fell, now with what it said before falling.
set -u
root="$PWD"; out="$root/out"; mkdir -p "$out"
export CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only RUST_BACKTRACE=1
command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
bash scripts/fixtures.sh > /dev/null 2>&1
perl -0pi -e 's/\.stderr\(Stdio::null\(\)\)/.stderr(std::fs::OpenOptions::new().create(true).append(true).open("\/tmp\/livewall-stderr.txt").unwrap())/' crates/app/tests/support/mod.rs
cargo test --locked -p livewall --features test-support --tests --no-run 2>&1 | tail -2
for suite in e2e_conversion e2e_privacy_transaction e2e_storage; do
  : > /tmp/livewall-stderr.txt; pkill -9 -x LiveWall; sleep 1
  LW_E2E=1 perl -e 'alarm shift; exec @ARGV' 600 cargo test --locked -p livewall --features test-support --test $suite -- --include-ignored --test-threads=1 > "$out/$suite.txt" 2>&1
  echo "=== $suite: $(grep -E 'test result' "$out/$suite.txt")"; grep -E '^test .*FAILED|panicked' "$out/$suite.txt"
  grep -v -E 'injected|cannot durably' /tmp/livewall-stderr.txt | head -70 | cut -c1-260
done
python3 probe/crash.py 3
git checkout -q -- crates
