#!/bin/bash
# Real state machine, synthetic bundles. No real app, IPC, network or /Applications.
set -euo pipefail
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source ./install.sh
# The weekly run names a seed for the other tests, and the installer refuses every variable like that.
unset LIVEWALL_QA_SEED
root="$(mktemp -d)"
root="$(cd -P -- "$root" && pwd -P)"
trap 'rm -rf -- "$root"' EXIT
unexpected() { touch "$root/unexpected-system-action"; return 99; }
mkdir "$root/apps" "$root/source" "$root/home"
HOME="$root/home"
dest="$root/apps/LiveWall.app"
source_app="$root/source/LiveWall.app"
work="$root/apps/.LiveWall.install.lock"
process="$root/process"
printf 'stopped\n' > "$process"
make_app() {
    mkdir -p "$1/Contents/MacOS"
    echo "$2" > "$1/Contents/Info.plist"
    for name in LiveWall lwctl; do printf '#!/bin/sh\nexit 99\n' > "$1/Contents/MacOS/$name"; chmod +x "$1/Contents/MacOS/$name"; done
}
make_app "$source_app" 2.4.0
MODE=good
FORGETS="" # the record a quitting app removes

# Exercise macOS primitives independently of the mocked transaction. They must
# really exclude a separate process, release the lock on exit and exchange both
# objects without a path gap. Run only on a temporary fixture volume.
if [[ "$(uname -s)" == Darwin ]]; then
    mkdir "$root/native" "$root/native/a" "$root/native/b"
    echo a > "$root/native/a/id"; echo b > "$root/native/b/id"
    (
        exec 9<"$root/native"; lock_parent
        if (exec 9<&-; exec 9<"$root/native"; lock_parent); then exit 1; fi
    )
    (exec 9<"$root/native"; lock_parent)
    move_bundle swap "$root/native/a" "$root/native/b"
    [[ "$(cat "$root/native/a/id")" == b && "$(cat "$root/native/b/id")" == a ]]
    if move_bundle exclusive "$root/native/a" "$root/native/b" 2>/dev/null; then exit 1; fi
    move_bundle exclusive "$root/native/a" "$root/native/c"
    [[ ! -e "$root/native/a" && "$(cat "$root/native/c/id")" == b ]]
    echo 'PASS: native lock, exclusion, release and atomic exchange'
fi

file_id() { [[ -e "$1" && ! -L "$1" ]] && ls -id -- "$1" | awk '{print "1:"$1}'; }
account_home() { printf '%s\n' "$HOME"; }
bundle_owner() { if [[ "$MODE" == otheraccount ]]; then echo "$((UID + 1)) anna"; else echo "$UID me"; fi; }
lock_parent() { [[ "$MODE" != lockbusy ]]; }
running_image() {
    [[ "$MODE" != queryfail ]] || return 2
    [[ "$(head -n 1 "$process")" == ending ]] || { cat "$process"; return; }
    tail -n +2 "$process" > "$process.next" && mv "$process.next" "$process"
    return 2
}
trash_previous() { [[ "$1" == "$work/LiveWall.app" ]] && mv -- "$1" "$root/trashed.$RANDOM.$RANDOM"; }
stage_copy() { [[ "$MODE" != copyfail ]] && cp -R "$1" "$2"; }
owned_stage() { [[ "$1" == "$work" ]] && ordinary_directory "$1"; }
ctl() {
    [[ "$1" == "$dest" ]] || { unexpected; return 1; }
    case "$2" in
        quit)
            touch "$root/quit"; [[ "$MODE" != quitfail ]] || return 1
            if [[ "$MODE" == slowquit ]]; then printf 'ending\nending\nstopped\n'; else printf 'stopped\n'; fi > "$process"
            [[ -z "$FORGETS" ]] || rm -f "$FORGETS"
            if [[ "$MODE" == quit_interrupted ]]; then trap - EXIT; exit 86; fi
            [[ "$MODE" != quietquit ]] ;;
        status) [[ "$(cat "$process")" == "$dest/Contents/MacOS/LiveWall" ]] ;;
        *) unexpected ;;
    esac
}
start_app() {
    [[ "$1" == "$dest" ]] || { unexpected; return 1; }
    if [[ "$MODE" == launchfail && "$(cat "$1/Contents/Info.plist")" == 2.4.0 ]]; then return 1; fi
    printf '%s/Contents/MacOS/LiveWall\n' "$1" > "$process"
}
move_bundle() {
    [[ "$2" == "$dest" && "$3" == "$work/LiveWall.app" || "$2" == "$work/LiveWall.app" && "$3" == "$dest" ]] \
        || { unexpected; return 1; }
    case "$1" in
        exclusive) ! exists "$3" && mv -- "$2" "$3" ;;
        swap) mv -- "$2" "$root/exchange" && mv -- "$3" "$2" && mv -- "$root/exchange" "$3" ;;
        *) unexpected ;;
    esac
}
checked_tool() {
    local tool="$1"; shift
    case "$tool" in
        mktemp) command mktemp "$@" ;;
        plutil)
            [[ "$1" != -lint ]] || return 0
            case "$2" in
                CFBundleIdentifier) echo io.github.belhetile.livewall ;;
                CFBundleExecutable) echo LiveWall ;;
                CFBundleShortVersionString) cat "$6" ;;
                *) unexpected ;;
            esac ;;
        lipo) if [[ "$MODE" == archfail ]]; then echo x86_64; else echo arm64; fi ;;
        codesign)
            [[ "$MODE" != badsig ]] || return 1
            [[ "$MODE" != brokenold || "${!#}" != "$dest" || -x "$dest/Contents/MacOS/lwctl" ]] || return 1
            if [[ "$1" == -d ]]; then
                if [[ "$MODE" == changed && "$3" == "$work/LiveWall.app" ]]; then printf 'CDHash=%040d\n' 2
                else printf 'CDHash=%040d\n' 1; fi
            fi ;;
        *) unexpected ;;
    esac
}

test_install() { install_bundle "$source_app" "$root/apps"; }
reset_case() {
    /bin/rm -rf -- "$work" "$dest"
    rm -f "$root/quit"
    printf 'stopped\n' > "$process"; MODE=good
}
expect_failure() {
    if test_install; then echo "unexpected install: $MODE" >&2; exit 1; fi
    [[ ! -e "$root/unexpected-system-action" ]]
}

[[ "$(preferred_parent yes no)" == /Applications ]]
for pair in "no no" "no yes" "yes yes"; do [[ "$(preferred_parent ${pair% *} ${pair#* })" == "$HOME/Applications" ]]; done
echo 'PASS: choose writable Applications or keep an existing per-user install'
test_install
[[ "$(cat "$dest/Contents/Info.plist")" == 2.4.0 && ! -e "$work" && ! -e "$root/quit" ]]
echo 'PASS: install starts and verifies a signed bundle without an installer helper'
for version in 2.0.0 2.1.0 2.2.0 2.3.0; do
    reset_case; make_app "$dest" "$version"; start_app "$dest"
    test_install
    [[ -e "$root/quit" && ! -e "$work" && "$(cat "$dest/Contents/Info.plist")" == 2.4.0 ]]
    echo "PASS: ordinary upgrade from $version"
done
for MODE in archfail badsig lockbusy copyfail changed queryfail; do
    make_old="$MODE"; reset_case; MODE="$make_old"; make_app "$dest" 2.3.0; old="$(file_id "$dest")"
    expect_failure
    [[ "$(file_id "$dest")" == "$old" && ! -e "$work" && ! -e "$root/quit" ]]
    echo "PASS: $MODE preserves the old bundle"
done
for MODE in quitfail launchfail; do
    make_old="$MODE"; reset_case; MODE="$make_old"; make_app "$dest" 2.3.0; start_app "$dest"; old="$(file_id "$dest")"
    expect_failure
    [[ "$(file_id "$dest")" == "$old" && ! -e "$work" && -e "$root/quit" && "$(cat "$process")" != stopped ]]
    echo "PASS: $MODE preserves or restores the previous running installation"
done
for MODE in slowquit quietquit; do
    make_old="$MODE"; reset_case; MODE="$make_old"; make_app "$dest" 2.3.0; start_app "$dest"
    test_install
    [[ -e "$root/quit" && ! -e "$work" && "$(cat "$dest/Contents/Info.plist")" == 2.4.0 ]]
    echo "PASS: $MODE still replaces the old bundle"
done
record="$HOME/Library/Application Support/LiveWall/swap-state.json"
mkdir -p "${record%/*}"
for version in 2.3.0 2.4.0; do
    reset_case; make_app "$dest" "$version"; start_app "$dest"; printf original > "$record"; FORGETS="$record"
    preflight_install "$root/apps"; test_install
    [[ -e "$root/quit" && "$(cat "$dest/Contents/Info.plist")" == 2.4.0 ]]
    if [[ "$version" == 2.3.0 ]]; then [[ "$(cat "$record")" == original ]]; else [[ ! -e "$record" ]]; fi
done
reset_case; make_app "$dest" 2.3.0; start_app "$dest"; printf before > "$record"; FORGETS=""; test_install
[[ "$(cat "$record")" == before ]]; rm "$record"
echo 'PASS: the original pictures 2.3 forgets while quitting reach the new version'
# A lost reply can follow an already completed Quit. A terminated installer
# has no shell variables on retry. Both must preserve even the exact last byte.
for interrupt in quietquit quit_interrupted; do
    reset_case; make_app "$dest" 2.3.0; start_app "$dest"
    printf 'original\n\n\n' > "$record"; cp "$record" "$root/expected"
    FORGETS="$record"; MODE="$interrupt"
    if [[ "$interrupt" == quietquit ]]; then version=2.4.0; test_install; else version=2.3.0; expect_failure; fi
    MODE=good; FORGETS=""
    if exists "$work"; then recover_stage "$work" "$dest"; fi
    cmp "$record" "$root/expected"
    [[ ! -e "$work" && "$(cat "$dest/Contents/Info.plist")" == "$version" ]]
done
echo 'PASS: lost Quit reply and abrupt exit preserve the exact legacy pictures record'

reset_case; make_app "$dest" 2.3.0; start_app "$dest"; MODE=otheraccount
if (preflight_install "$root/apps") 2> "$root/refusal"; then exit 1; fi
grep -q 'belongs to the account anna' "$root/refusal"
[[ ! -e "$root/quit" && "$(cat "$dest/Contents/Info.plist")" == 2.3.0 ]]
MODE=good; preflight_install "$root/apps"
echo 'PASS: the app of another account is refused before anything is downloaded'
reset_case; make_app "$dest" 2.3.0; rm "$dest/Contents/MacOS/lwctl"; MODE=brokenold
test_install
[[ ! -e "$work" && "$(cat "$dest/Contents/Info.plist")" == 2.4.0 && -x "$dest/Contents/MacOS/lwctl" ]]
echo 'PASS: a damaged copy is replaced'
reset_case; make_app "$dest" 2.3.0; mkdir "$work"
preflight_install "$root/apps"; [[ ! -e "$work" ]]; mkdir "$work"; test_install
[[ ! -e "$work" && "$(cat "$dest/Contents/Info.plist")" == 2.4.0 ]]
echo 'PASS: the empty lock of an older installer is no obstacle'
reset_case; make_app "$dest" 2.3.0
old="$(file_id "$dest")"; mkdir "$work"; stage_copy "$source_app" "$work/LiveWall.app"; new="$(file_id "$work/LiveWall.app")"
record_state "$work" "$old" "$new"; move_bundle swap "$work/LiveWall.app" "$dest"
recover_stage "$work" "$dest"
[[ "$(file_id "$dest")" == "$old" && ! -e "$work" ]]
echo 'PASS: interrupted replacement restores exact old bundle on next attempt'
mkdir "$work"; stage_copy "$source_app" "$work/LiveWall.app"; new="$(file_id "$work/LiveWall.app")"
record_state "$work" "$old" "$new"; move_bundle swap "$work/LiveWall.app" "$dest"; start_app "$dest"
recover_stage "$work" "$dest"
[[ "$(file_id "$dest")" == "$new" && ! -e "$work" ]]
echo 'PASS: interrupted cleanup keeps the verified running installation'
mkdir "$work"; record_state "$work" "$old" "$new" complete
recover_stage "$work" "$dest"
[[ ! -e "$work" && "$(file_id "$dest")" == "$new" ]]
echo 'PASS: retry after previous app cleanup preserves the committed new bundle'
reset_case; mkdir "$work"; echo keep > "$work/unknown"
expect_failure
[[ "$(cat "$work/unknown")" == keep && ! -e "$dest" ]]
echo 'PASS: unrecognized old lock stays intact'
reset_case; MODE=launchfail
expect_failure
[[ ! -e "$work" && "$(cat "$dest/Contents/Info.plist")" == 2.4.0 ]]
echo 'PASS: first launch refusal keeps the verified app for normal macOS approval'
reset_case; make_app "$dest" 2.3.0; printf '/other/LiveWall\n' > "$process"
expect_failure
[[ ! -e "$root/quit" && ! -e "$work" ]]
echo 'PASS: other running copy is not quit'
reset_case
(
    export LIVEWALL_BUILD=42 LIVEWALL_VERSION=2.4.0 LIVEWALL_SPARKLE_ARCHIVE=/fixture LIVEWALL_SPARKLE_PUBLIC_KEY=fixture
    require_clean_installer_environment build
    if (require_clean_installer_environment); then exit 1; fi
    export LIVEWALL_DATA_DIR=/fixture
    if (require_clean_installer_environment build); then exit 1; fi
)
echo 'PASS: documented build settings allowed only while building; profile override refused'

# Exercise crashes after and single failures before every transaction phase.
# The hooks wrap only these named fixture functions; originals still run. The
# helper app, replacement, ledger and retry below use the real transaction.
for point in initial stage_copy sealed remember_pictures quit_for_install settle_pictures move_bundle start_app complete trash_previous discard_stage \
    lock_parent file_id running_image plutil lipo codesign mktemp; do
    kinds="fail_before stop_after"
    # Utility results can be consumed inside a command substitution; failure is
    # injected there, whereas abrupt whole-transaction stops belong at phases above.
    case "$point" in lock_parent|file_id|running_image|plutil|lipo|codesign|mktemp) kinds=fail_before ;; esac
    for kind in $kinds; do (
        reset_case; make_app "$dest" 2.3.0; start_app "$dest"
        printf 'old wallpaper\n\n' > "$record"; cp "$record" "$root/expected"
        FORGETS="$record"
        case "$point" in
            initial|sealed|complete) fn=record_state ;;
            plutil|lipo|codesign|mktemp) fn=checked_tool ;;
            *) fn="$point" ;;
        esac
        # The function name comes only from the fixed list above.
        original="$(declare -f "$fn")"; eval "${original/#$fn /ordinary }"
        selected() {
            case "$point" in
                initial) [[ "$3" == staging ]] ;;
                sealed) [[ "$3" != staging && "${4:-pending}" == pending ]] ;;
                complete) [[ "${4:-pending}" == complete ]] ;;
                plutil|lipo|codesign|mktemp) [[ "$1" == "$point" ]] ;;
                *) return 0 ;;
            esac
        }
        inject() {
            if [[ ! -f "$root/armed" ]] || ! selected "$@"; then ordinary "$@"; return; fi
            rm "$root/armed"; : > "$root/injected"
            [[ "$kind" != fail_before ]] || return 73
            ordinary "$@" || return 1
            trap - EXIT; exit 86
        }
        rm -f "$root/injected"; : > "$root/armed"; eval "$fn() { inject \"\$@\"; }"
        if test_install > "$root/step.log" 2>&1; then echo "Missing failure: $point/$kind" >&2; exit 1; fi
        [[ -f "$root/injected" ]] || { cat "$root/step.log" >&2; exit 1; }
        eval "$original"
        # Empty old locks are discarded on entry. A phase with a retained
        # record and a running original requires an explicit retry of its Quit.
        if exists "$work"; then
            drop_empty_stage "$work"
            if exists "$work"; then recover_stage "$work" "$dest" retry; fi
        fi
        validate_candidate "$dest"; cmp "$record" "$root/expected"
        [[ ! -e "$work" && ! -e "$root/unexpected-system-action" ]]
        printf 'PASS: installer %s / %s\n' "$point" "$kind"
    ); done
done

# Download boundary fixture: typed parser/curl/stat/ditto are fully mocked.
# No network, actual platform temp lookup, archive extraction, or helper run.
download_parent="$root/download-parent"
download_root="$download_parent/livewall-download.ABCDEFGH1234"
mkdir -p "$download_root"
: > "$download_root/release.json"
printf synthetic > "$download_root/LiveWall-macOS.zip"
hash="$(printf '%064d' 1)"
dmg_hash="$(printf '%064d' 2)"
manifest="$download_root/SHA256SUMS.txt"
write_sums() { printf '%s  LiveWall-macOS.zip\n%s  LiveWall.dmg\n' "$hash" "$dmg_hash" > "$manifest"; }
write_sums
BOUNDARY_MODE=good
boundary_arm="$root/download-armed"

checked_tool() {
    local name="$1"; shift
    if [[ "${fail_once:-}" == "$name" && -e "$boundary_arm" ]]; then rm "$boundary_arm"; return 74; fi
    case "$name" in
        getconf)
            [[ "$#" == 1 && "$1" == DARWIN_USER_TEMP_DIR ]] || { unexpected; return 2; }
            printf '%s\n' "$download_parent" ;;
        stat)
            [[ "$#" == 3 && "$1" == -f ]] || { unexpected; return 2; }
            case "$2" in
                '%d:%i:%u:%p')
                    local ino mode=40700 owner="$UID"
                    case "$3" in "$download_parent") ino=1 ;; "$download_root") ino=2 ;; *) unexpected; return 2 ;; esac
                    [[ "$BOUNDARY_MODE" != wrong_mode ]] || mode=40755
                    [[ "$BOUNDARY_MODE" != wrong_owner ]] || owner=0
                    [[ "$BOUNDARY_MODE" != root_drift || "$3" != "$download_root" ]] || ino=3
                    printf '1:%s:%s:%s\n' "$ino" "$owner" "$mode" ;;
                '%u:%l') printf '%s:1\n' "$UID" ;;
                '%z') if [[ "$BOUNDARY_MODE" == oversized ]]; then printf '536870913\n'; else printf '9\n'; fi ;;
                *) unexpected ;;
            esac ;;
        curl)
            # Exact first option, protocols, redirects, count, input URL and output path.
            [[ "$#" == 17 && "$1" == -q && "$2" == --proto && "$3" == =https \
                && "$4" == --proto-redir && "$5" == =https && "$6" == --max-redirs \
                && "$8" == --connect-timeout && "$9" == 15 && "${10}" == --max-time \
                && "${12}" == --max-filesize && "${16}" == -o && "${17}" == "$download_root/network-fixture" ]] || { unexpected; return 2; }
            case "${15}" in
                https://api.github.com/repos/BelHetile/LiveWall/releases/latest) [[ "$7" == 0 && "${14}" == -fsS && "${13}" == 1048576 ]] || { unexpected; return 2; } ;;
                https://github.com/BelHetile/LiveWall/releases/download/v2.4.0/LiveWall-macOS.zip) [[ "$7" == 5 && "${14}" == -fsSL && "${13}" == 536870912 ]] || { unexpected; return 2; } ;;
                https://github.com/BelHetile/LiveWall/releases/download/v2.4.0/SHA256SUMS.txt) [[ "$7" == 5 && "${14}" == -fsSL && "${13}" == 65536 ]] || { unexpected; return 2; } ;;
                *) unexpected; return 2 ;;
            esac
            if [[ -n "${cut_at:-}" ]]; then
                printf '%s' "${payload:0:cut_at}" > "${17}"
                return 18
            fi
            touch "$root/mock-curl" ;;
        plutil)
            [[ "$#" == 9 && "$1" == -extract && "$3" == raw && "$4" == -expect \
                && "$6" == -n && "$7" == -o && "$8" == - && "$9" == "$download_root/release.json" ]] || { unexpected; return 2; }
            case "$2:$5" in
                tag_name:string)
                    case "$BOUNDARY_MODE" in bad_tag) printf 'v02.4.0' ;; tag_newline) printf 'v2.4.0\n' ;; *) printf 'v2.4.0' ;; esac ;;
                html_url:string) if [[ "$BOUNDARY_MODE" == wrong_repo ]]; then printf 'https://github.com/Other/LiveWall/releases/tag/v2.4.0'; else printf 'https://github.com/BelHetile/LiveWall/releases/tag/v2.4.0'; fi ;;
                draft:bool) if [[ "$BOUNDARY_MODE" == draft ]]; then printf true; else printf false; fi ;;
                prerelease:bool) if [[ "$BOUNDARY_MODE" == prerelease ]]; then printf true; else printf false; fi ;;
                assets:array)
                    case "$BOUNDARY_MODE" in parser_failure) return 1 ;; too_many_assets) printf 65 ;; duplicate) printf 3 ;; *) printf 2 ;; esac ;;
                assets.0.name:string) if [[ "$BOUNDARY_MODE" == alias_name ]]; then printf 'LiveWall-macOS.zip.backup'; else printf 'LiveWall-macOS.zip'; fi ;;
                assets.1.name:string) printf SHA256SUMS.txt ;;
                assets.2.name:string) printf LiveWall-macOS.zip ;;
                assets.0.browser_download_url:string|assets.2.browser_download_url:string)
                    if [[ "$BOUNDARY_MODE" == wrong_url ]]; then printf 'https://example.invalid/LiveWall-macOS.zip'; else printf 'https://github.com/BelHetile/LiveWall/releases/download/v2.4.0/LiveWall-macOS.zip'; fi ;;
                assets.1.browser_download_url:string) printf 'https://github.com/BelHetile/LiveWall/releases/download/v2.4.0/SHA256SUMS.txt' ;;
                *) unexpected; return 2 ;;
            esac ;;
        shasum)
            [[ "$#" == 3 && "$1" == -a && "$2" == 256 && "$3" == "$download_root/LiveWall-macOS.zip" ]] || { unexpected; return 2; }
            if [[ "$BOUNDARY_MODE" == wrong_hash || "$BOUNDARY_MODE" == post_hash && -e "$root/mock-extract" ]]; then printf '%s  %s\n' "$dmg_hash" "$3"; else printf '%s  %s\n' "$hash" "$3"; fi ;;
        ditto)
            [[ "$#" == 4 && "$1" == -x && "$2" == -k && "$3" == "$download_root/LiveWall-macOS.zip" \
                && "$4" == "$download_root" && "$(umask)" == 0022 ]] || { unexpected; return 2; }
            touch "$root/mock-extract"
            mkdir "$download_root/LiveWall.app" ;;
        *) unexpected ;;
    esac
}

[[ "$(release_tag "$download_root/release.json")" == v2.4.0 ]]
for BOUNDARY_MODE in bad_tag tag_newline wrong_repo draft prerelease parser_failure too_many_assets duplicate alias_name wrong_url; do
    if release_tag "$download_root/release.json" >/dev/null; then echo "Expected release refusal ($BOUNDARY_MODE)" >&2; exit 1; fi
    echo "PASS: typed release mock rejects $BOUNDARY_MODE"
done
BOUNDARY_MODE=good
fetch_release "$download_root/network-fixture"
fetch_asset "$download_root/network-fixture" v2.4.0 LiveWall-macOS.zip
fetch_asset "$download_root/network-fixture" v2.4.0 SHA256SUMS.txt
rm "$root/mock-curl"
if fetch_asset "$download_root/network-fixture" v2.4.0 https://example.invalid/file; then exit 1; fi
if fetch_asset "$download_root/network-fixture" ../v2.4.0 LiveWall-macOS.zip; then exit 1; fi
[[ ! -e "$root/mock-curl" ]]
echo 'PASS: fixed initial HTTPS URLs/curlrc-protocol restrictions (mock only)'

[[ "$(zip_checksum "$manifest")" == "$hash" ]]
printf '%s  LiveWall-macOS.zip\n' "$hash" >> "$manifest"
if zip_checksum "$manifest" >/dev/null; then exit 1; fi
printf '%s  LiveWall-macOS.zip\n' "$hash" > "$manifest"
if zip_checksum "$manifest" >/dev/null; then exit 1; fi
write_sums
printf '%s  other-file\n' "$hash" >> "$manifest"
if zip_checksum "$manifest" >/dev/null; then exit 1; fi
write_sums
echo 'PASS: canonical checksum rows; duplicate, missing, unrelated refuse'

[[ "$(private_download_parent)" == "$download_parent" ]]
parent_stamp="$(private_dir_stamp "$download_parent")"
root_stamp="$(private_dir_stamp "$download_root")"
verify_download_root "$download_parent" "$parent_stamp" "$download_root" "$root_stamp"
for BOUNDARY_MODE in wrong_owner wrong_mode root_drift; do
    if verify_download_root "$download_parent" "$parent_stamp" "$download_root" "$root_stamp"; then exit 1; fi
    echo "PASS: synthetic root refuses $BOUNDARY_MODE"
done
BOUNDARY_MODE=oversized
if bounded_download "$download_root/LiveWall-macOS.zip" 536870912; then exit 1; fi
BOUNDARY_MODE=good
make_app "$dest" 2.3.0
old_id="$(file_id "$dest")"
for fail_once in getconf stat curl plutil shasum ditto; do
    : > "$boundary_arm"
    case "$fail_once" in
        getconf) if private_download_parent >/dev/null; then exit 1; fi ;;
        stat) if verify_download_root "$download_parent" "$parent_stamp" "$download_root" "$root_stamp"; then exit 1; fi ;;
        curl) if fetch_release "$download_root/network-fixture"; then exit 1; fi ;;
        plutil) if release_tag "$download_root/release.json" >/dev/null; then exit 1; fi ;;
        shasum|ditto) if extract_private_zip "$download_parent" "$parent_stamp" "$download_root" "$root_stamp" "$hash"; then exit 1; fi ;;
    esac
    [[ ! -e "$boundary_arm" && ! -e "$root/mock-extract" && ! -e "$download_root/LiveWall.app" ]]
    echo "PASS: download command failed once: $fail_once"
done
unset fail_once
payload='short release fixture'
for ((cut_at=0;cut_at<=${#payload};cut_at++)); do
    if fetch_asset "$download_root/network-fixture" v2.4.0 LiveWall-macOS.zip; then exit 1; fi
    [[ "$(cat "$download_root/network-fixture")" == "${payload:0:cut_at}" && ! -e "$root/mock-extract" ]]
done
unset cut_at
[[ "$(file_id "$dest")" == "$old_id" && "$(cat "$dest/Contents/Info.plist")" == 2.3.0 && ! -e "$work" ]]
echo 'PASS: interrupted synthetic download at every byte refuses to continue'
umask 077
extract_private_zip "$download_parent" "$parent_stamp" "$download_root" "$root_stamp" "$hash"
[[ "$(umask)" == 0077 && -e "$root/mock-extract" ]]
rmdir "$download_root/LiveWall.app"
rm "$root/mock-extract"
BOUNDARY_MODE=wrong_hash
if extract_private_zip "$download_parent" "$parent_stamp" "$download_root" "$root_stamp" "$hash"; then exit 1; fi
[[ ! -e "$root/mock-extract" ]]
BOUNDARY_MODE=post_hash
if extract_private_zip "$download_parent" "$parent_stamp" "$download_root" "$root_stamp" "$hash"; then exit 1; fi
[[ -e "$root/mock-extract" && -d "$download_root/LiveWall.app" ]]
echo 'PASS: extraction private umask scope; prehash refuses, posthash retains (mock only)'
[[ ! -e "$root/unexpected-system-action" ]]
echo "All installer and download boundary fixtures passed."
