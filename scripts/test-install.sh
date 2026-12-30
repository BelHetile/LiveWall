#!/bin/bash
# Test ONLY synthetic bundles under a temporary directory. Never run the real installer,
# launch an app, inspect processes, elevate privileges or write to /Applications.
set -euo pipefail
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source ./install.sh

root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
source_app="$root/New.app"
parent="$root/Applications"
target="$parent/LiveWall.app"
mkdir -p "$source_app/Contents/MacOS" "$parent"
touch "$source_app/Contents/Info.plist" "$source_app/Contents/MacOS/"{LiveWall,lwctl}
chmod +x "$source_app/Contents/MacOS/"{LiveWall,lwctl}
echo new > "$source_app/marker"
MODE=good

# Fake only external application/system actions; keep real temporary file moves/copies.
sudo() { touch "$root/unexpected-system-action"; echo "unexpected privilege escalation" >&2; return 99; }
open() { touch "$root/unexpected-system-action"; echo "unexpected launch" >&2; return 99; }
pkill() { touch "$root/unexpected-system-action"; echo "unexpected force quit" >&2; return 99; }
pgrep() {
    [[ "$#" == 2 && "$1" == -x && "$2" == LiveWall ]] || { touch "$root/unexpected-system-action"; return 2; }
    case "$MODE" in
        running) return 0 ;;
        queryfail) return 2 ;;
        race_after_validate) [[ -e "$root/validated" ]] ;;
        race_after_quarantine) [[ -e "$root/quarantine" ]] ;;
        race_after_move) [[ -e "$root/old-moved" ]] ;;
        *) return 1 ;;
    esac
}
osascript() { touch "$root/unexpected-system-action"; echo "unexpected automatic Quit" >&2; return 99; }
sleep() { :; }
xattr() { touch "$root/quarantine"; }
ditto() {
    touch "$root/copied"
    if [[ "$MODE" == copyfail ]]; then
        mkdir "$2"
        return 1
    fi
    cp -R "$1" "$2"
}
plutil() {
    if [[ "$1" == -lint ]]; then return 0; fi
    case "$2" in
        CFBundleIdentifier)
            if [[ "$MODE" == identity ]]; then echo wrong; else echo io.github.belhetile.livewall; fi ;;
        CFBundleExecutable) echo LiveWall ;;
        *) return 1 ;;
    esac
}
lipo() { if [[ "$MODE" == wrongarch ]]; then echo x86_64; else echo arm64; fi; }
codesign() { touch "$root/validated"; [[ "$MODE" != invalid ]]; }
mv() {
    if [[ "$2" == "$target" && "$3" == */Previous.app ]]; then
        touch "$root/old-moved"
    fi
    if [[ "$2" == */.LiveWall.install.*/LiveWall.app && "$3" == "$target" ]]; then
        touch "$root/new-moved"
    fi
    if [[ "$MODE" == replacefail || "$MODE" == recoverfail ]]; then
        if [[ "$2" == */.LiveWall.install.*/LiveWall.app && "$3" == "$target" ]]; then return 1; fi
        if [[ "$MODE" == recoverfail && "$2" == */Previous.app && "$3" == "$target" ]]; then return 1; fi
    fi
    /bin/mv "$@"
}

fixture() {
    rm -rf "$target"
    rm -f "$root/copied" "$root/validated" "$root/quarantine" "$root/old-moved" "$root/new-moved"
    mkdir "$target"
    echo old > "$target/marker"
}
no_staging() {
    [[ ! -e "$parent/.LiveWall.install.lock" ]]
    [[ -z "$(find "$parent" -maxdepth 1 -name '.LiveWall.install.*' -print)" ]]
}
expect_old() {
    if install_bundle "$source_app" "$target"; then
        echo "Expected failure ($MODE)" >&2; exit 1
    fi
    [[ "$(cat "$target/marker")" == old ]]
    no_staging
}

for MODE in copyfail identity wrongarch invalid replacefail; do
    fixture
    expect_old
    echo "PASS: $MODE preserves old bundle"
done

for MODE in running queryfail; do
    fixture
    expect_old
    [[ ! -e "$root/copied" && ! -e "$root/validated" && ! -e "$root/quarantine" && ! -e "$root/old-moved" && ! -e "$root/new-moved" ]]
    [[ ! -e "$root/unexpected-system-action" ]]
    echo "PASS: $MODE refuses before staging, privileges, Quit or replacement"
done

MODE=race_after_validate
fixture
expect_old
[[ -e "$root/copied" && -e "$root/validated" && ! -e "$root/quarantine" && ! -e "$root/old-moved" && ! -e "$root/new-moved" ]]
echo "PASS: process discovered after validation leaves previous app untouched"

MODE=race_after_quarantine
fixture
expect_old
[[ -e "$root/quarantine" && ! -e "$root/old-moved" && ! -e "$root/new-moved" ]]
echo "PASS: process discovered after staging-only quarantine removal refuses replacement"

MODE=race_after_move
fixture
expect_old
[[ -e "$root/old-moved" && ! -e "$root/new-moved" ]]
echo "PASS: process discovered between renames restores previous app"

MODE=running
if ( launch_installed "$target" ); then exit 1; fi
[[ ! -e "$root/unexpected-system-action" ]]
echo "PASS: running process refuses post-install launch"

MODE=good
fixture
install_bundle "$source_app" "$target"
[[ "$(cat "$target/marker")" == new ]]
no_staging
echo "PASS: verified upgrade"

rm -rf "$target"
install_bundle "$source_app" "$target"
[[ "$(cat "$target/marker")" == new ]]
no_staging
echo "PASS: verified first install"

rm -rf "$target"
echo untouched > "$root/foreign"
ln -s "$root/foreign" "$target"
if install_bundle "$source_app" "$target"; then exit 1; fi
[[ -L "$target" && "$(cat "$root/foreign")" == untouched ]]
no_staging
echo "PASS: non-bundle destination remains untouched"

fixture
mkdir "$parent/.LiveWall.install.lock"
if install_bundle "$source_app" "$target"; then exit 1; fi
[[ "$(cat "$target/marker")" == old && -d "$parent/.LiveWall.install.lock" ]]
rmdir "$parent/.LiveWall.install.lock"
echo "PASS: concurrent installer refused"

MODE=recoverfail
fixture
if install_bundle "$source_app" "$target"; then exit 1; fi
[[ ! -e "$target" && ! -e "$parent/.LiveWall.install.lock" ]]
backup="$(find "$parent" -name Previous.app -type d -print)"
[[ -n "$backup" && "$(cat "$backup/marker")" == old ]]
echo "PASS: failed rollback retains previous bundle for recovery"
[[ ! -e "$root/unexpected-system-action" ]]
echo "16 installer fixture cases passed"
