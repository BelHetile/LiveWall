#!/bin/bash
# Synthetic call-order/refusal fixtures only. The real candidate helper and /Applications
# are never opened, inspected, executed or written by this test.
set -euo pipefail
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source ./install.sh
root="$(mktemp -d)"
root="$(cd -P -- "$root" && pwd -P)"
trap 'rm -rf -- "$root"' EXIT
source_app="$root/LiveWall.app"
target=/Applications/LiveWall.app
mkdir -p "$source_app/Contents/MacOS"
touch "$source_app/Contents/Info.plist"
for name in LiveWall lwctl lwinstall-publish; do printf '#!/bin/bash\nexit 99\n' > "$source_app/Contents/MacOS/$name"; done
chmod +x "$source_app/Contents/MacOS/"{LiveWall,lwctl,lwinstall-publish}
MODE=good

unexpected() { touch "$root/unexpected-system-action"; return 99; }
sudo() { unexpected; }
open() { unexpected; }
pkill() { unexpected; }
killall() { unexpected; }
osascript() { unexpected; }
xattr() { unexpected; }
# The production shell stage path must not use these tools at all.
ditto() { unexpected; }
mv() { unexpected; }

checked_tool() {
    local name="$1"; shift
    case "$name" in
        pgrep)
            [[ "$#" == 2 && "$1" == -x && "$2" == LiveWall ]] || { unexpected; return 2; }
            case "$MODE" in
                running) return 0 ;;
                queryfail) return 2 ;;
                late_running) [[ -e "$root/preflight" ]] ;;
                *) return 1 ;;
            esac ;;
        stat)
            [[ "$#" == 3 && "$1" == -f && "$3" == "$source_app"* ]] || { unexpected; return 2; }
            [[ -e "$3" && ! -L "$3" ]] || return 1
            if [[ "$MODE" == identity_drift && -e "$root/validated" || "$MODE" == late_identity_drift && -e "$root/preflight" ]]; then
                printf 'changed\n'
            else
                printf 'synthetic-stamp\n'
            fi ;;
        plutil)
            if [[ "$1" == -lint ]]; then return 0; fi
            case "$2" in
                CFBundleIdentifier) if [[ "$MODE" == wrong_identity ]]; then echo wrong; else echo io.github.belhetile.livewall; fi ;;
                CFBundleExecutable) echo LiveWall ;;
                *) unexpected ;;
            esac ;;
        lipo)
            if [[ "$MODE" == wrong_arch && "$2" == */lwinstall-publish ]]; then echo x86_64; else echo arm64; fi ;;
        codesign)
            touch "$root/validated"
            [[ "$MODE" != invalid_signature ]]
            if [[ "$MODE" == late_signature && -e "$root/preflight" ]]; then return 1; fi
            [[ "$MODE" != invalid_signature ]] ;;
        *) unexpected ;;
    esac
}

invoke_candidate() {
    [[ -e "$root/validated" ]] || { unexpected; return 99; }
    case "$1" in
        "$source_app/Contents/MacOS/lwctl")
            [[ "$#" == 2 && "$2" == manual-install-state ]] || { unexpected; return 99; }
            touch "$root/preflight"
            case "$MODE" in
                prior) printf 'PRIOR_EVIDENCE_REQUIRES_REVIEW\n'; return 1 ;;
                unknown) printf 'UNKNOWN_REQUIRES_REVIEW\n'; return 1 ;;
                unknown_zero) printf 'UNKNOWN_REQUIRES_REVIEW\n'; return 0 ;;
                os_refuses) return 126 ;;
                positive_bad_status) printf 'NO_RECOGNIZED_LOCAL_EVIDENCE\n'; return 1 ;;
                extra_line) printf 'NO_RECOGNIZED_LOCAL_EVIDENCE\n\n'; return 0 ;;
                *) printf 'NO_RECOGNIZED_LOCAL_EVIDENCE\n' ;;
            esac ;;
        "$source_app/Contents/MacOS/lwinstall-publish")
            [[ "$#" == 1 && -e "$root/preflight" ]] || { unexpected; return 99; }
            touch "$root/publisher"
            case "$MODE" in
                refused_publication) return 1 ;;
                uncertain_success) printf 'FRESH_INSTALL_PUBLISHED\n'; return 1 ;;
                unexpected_publication) printf 'unexpected\n' ;;
                extra_published_line) printf 'FRESH_INSTALL_PUBLISHED\n\n' ;;
                *) printf 'FRESH_INSTALL_PUBLISHED\n' ;;
            esac ;;
        *) unexpected ;;
    esac
}

clear_markers() { rm -f -- "$root/validated" "$root/preflight" "$root/publisher"; }
expect_refusal() {
    clear_markers
    if install_bundle "$source_app" "$target"; then echo "Expected refusal ($MODE)" >&2; exit 1; fi
    [[ ! -e "$root/unexpected-system-action" ]]
}

for MODE in running queryfail wrong_identity wrong_arch invalid_signature identity_drift; do
    expect_refusal
    [[ ! -e "$root/preflight" && ! -e "$root/publisher" ]]
    printf 'PASS: %s refuses before candidate execution\n' "$MODE"
done
for MODE in prior unknown unknown_zero os_refuses positive_bad_status extra_line late_running late_signature late_identity_drift; do
    expect_refusal
    [[ -e "$root/preflight" && ! -e "$root/publisher" ]]
    printf 'PASS: %s refuses before publication helper\n' "$MODE"
done
for MODE in refused_publication uncertain_success unexpected_publication extra_published_line; do
    expect_refusal
    [[ -e "$root/preflight" && -e "$root/publisher" ]]
    printf 'PASS: %s no success or fallback\n' "$MODE"
done
MODE=good
clear_markers
install_bundle "$source_app" "$target"
[[ -e "$root/preflight" && -e "$root/publisher" ]]
echo 'PASS: fixed exact successful helper receipt (mock only)'

# Missing old-release helper cannot fall back to the former shell installer.
clear_markers
rm "$source_app/Contents/MacOS/lwinstall-publish"
expect_refusal
[[ ! -e "$root/preflight" ]]
printf '#!/bin/bash\nexit 99\n' > "$source_app/Contents/MacOS/lwinstall-publish"
chmod +x "$source_app/Contents/MacOS/lwinstall-publish"
echo 'PASS: missing exclusive helper refuses'

clear_markers
if install_bundle "$source_app" "$root/other.app"; then exit 1; fi
[[ ! -e "$root/preflight" ]]
echo 'PASS: nonfixed destination refuses without touching it'

clear_markers
export LIVEWALL_TEST_OVERRIDE=synthetic
if install_bundle "$source_app" "$target"; then exit 1; fi
unset LIVEWALL_TEST_OVERRIDE
[[ ! -e "$root/validated" && ! -e "$root/preflight" ]]
echo 'PASS: inherited profile override refuses before validation or execution'

[[ ! -e "$root/unexpected-system-action" ]]
echo '23 fresh-only installer fixture cases passed (native publisher not executed)'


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

checked_tool() {
    local name="$1"; shift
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
# Static generated notes policy, not CI/release execution.
grep -F 'The installer is fresh-only.' ../.github/workflows/release.yml >/dev/null
grep -F '**Replace** or **Keep Both**' ../.github/workflows/release.yml >/dev/null
echo 'PASS: generated fresh-only release notes'
echo 'All download boundary fixtures passed (system tools mocked, no network)'
