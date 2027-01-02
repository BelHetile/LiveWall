#!/bin/bash
# The end-to-end suites with what macOS has to find mistakes: freed memory is overwritten, a message to a freed object and
# a call of AppKit outside the main thread stop the app.
set -u
root="$PWD"; out="$root/out"; run="$root/run"; mkdir -p "$out" "$run"
command -v ffmpeg >/dev/null || brew install ffmpeg >/dev/null 2>&1
bash scripts/fixtures.sh > "$out/fixtures.txt" 2>&1; tail -1 "$out/fixtures.txt"
checker=$(ls "$(xcode-select -p)/usr/lib/libMainThreadChecker.dylib" /Applications/Xcode*.app/Contents/Developer/usr/lib/libMainThreadChecker.dylib 2>/dev/null | head -1); echo "checker: $checker; $(csrutil status)"
cargo test --locked -p livewall --features test-support --tests --no-run 2>&1 | grep Executable > "$run/suites.txt"; wc -l < "$run/suites.txt"
cargo build --locked -p lwctl 2>&1 | tail -1
reports=~/Library/Logs/DiagnosticReports; ls $reports 2>/dev/null > "$run/known.txt"
# A call on the wrong thread has to be found at all.
cat > "$run/wrong.swift" <<'EOF'
import AppKit
let view = NSView(frame: .zero)
DispatchQueue.global().async { view.needsDisplay = true; view.frame = .zero; print("nobody noticed"); exit(0) }
RunLoop.main.run(until: Date().addingTimeInterval(3))
EOF
swiftc "$run/wrong.swift" -o "$run/wrong" 2>&1 | grep error:; DYLD_INSERT_LIBRARIES="$checker" MTC_CRASH_ON_REPORT=1 "$run/wrong" 2>&1 | head -3 | cut -c1-200; echo "the checker itself: exit ${PIPESTATUS[0]}"
once() { # suite, name of the setting, settings
  local binary began code; binary=$(grep -E "tests/$1\.rs" "$run/suites.txt" | sed -E 's/.*\((.*)\).*/\1/'); [ -n "$binary" ] || { echo "no $1"; return; }
  pkill -9 -x LiveWall; sleep 1; began=$(date +%s)
  (cd crates/app && env LW_E2E=1 "${@:3}" perl -e 'alarm shift; exec @ARGV' 900 "$root/${binary#"$root/"}" --include-ignored --test-threads=1) > "$out/strict-$1-$2.txt" 2>&1; code=$?
  echo "=== $1, $2: exit $code, $(( $(date +%s) - began )) s, $(grep -E '^test result|: ok$|skipped|verified' "$out/strict-$1-$2.txt" | tail -1)"
  grep -h -i -E 'Main Thread Checker|deallocated instance|malloc: \*\*\*|objc\[[0-9]+\]' "$out/strict-$1-$2.txt" | sort | uniq -c | sort -rn | head -6 | cut -c1-260
  [ $code = 0 ] || grep -E -A4 'FAILED|panicked' "$out/strict-$1-$2.txt" | head -24 | cut -c1-400
}
list="e2e_desktop e2e_media e2e_hotkeys e2e_ipc e2e_conversion e2e_phase2 e2e_playlists e2e_references e2e_storage e2e_persistence e2e_privacy_transaction e2e_wallpaper_tint e2e_adaptive_fps"
for suite in ${suites:-$list}; do once "$suite" threads DYLD_INSERT_LIBRARIES="$checker" MTC_CRASH_ON_REPORT=1; done
for suite in ${suites:-$list}; do once "$suite" memory MallocScribble=1 MallocPreScribble=1 MallocGuardEdges=1 NSZombieEnabled=YES OBJC_DEBUG_POOL_ALLOCATION=YES; done
echo "=== crash reports"; ls $reports 2>/dev/null | grep -v -x -F -f "$run/known.txt" | while read -r one; do echo "$one"; cp "$reports/$one" "$out/"; done