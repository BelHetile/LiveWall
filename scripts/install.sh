#!/bin/bash
set -euo pipefail

say() { printf '\033[1;35m==>\033[0m %s\n' "$1"; }
fail() {
    printf '\033[1;31mError:\033[0m %s\n' "$1" >&2
    exit 1
}

# Fixed Apple tools; do not resolve installer admission tools from PATH.
checked_tool() {
    local name="$1"; shift
    case "$name" in
        pgrep|plutil|lipo|codesign|stat) "/usr/bin/$name" "$@" ;;
        *) return 64 ;;
    esac
}

# Never send Quit or force termination. Process-query failure is unknown.
require_stopped() {
    local result
    if checked_tool pgrep -x LiveWall >/dev/null 2>&1; then
        fail "LiveWall is running. This fresh-only installer will not quit or replace it. Preserve all library and recovery evidence and seek supervised migration guidance."
    else
        result=$?
        [[ "$result" == 1 ]] || fail "Could not verify that LiveWall is stopped; no automatic installation is safe."
    fi
}

require_clean_installer_environment() {
    local name
    [[ "$UID" != 0 && "$EUID" == "$UID" && -n "${HOME:-}" ]] || fail "Run the installer as your own non-root account, without sudo."
    while IFS= read -r name; do
        case "$name" in
            LIVEWALL_*|LW_*|DYLD_*|LD_*|SUDO_*|DOAS_*) fail "An account, profile or loader override is present; installation refused." ;;
        esac
    done < <(compgen -e)
}

candidate_stamp() {
    local path="$1"
    [[ ! -L "$path" ]] && checked_tool stat -f '%d:%i:%u:%p:%l:%z:%m:%c' "$path"
}

validate_candidate() {
    local app="$1" info="$1/Contents/Info.plist" name binary
    [[ -d "$app" && ! -L "$app" && -d "$app/Contents" && ! -L "$app/Contents" \
        && -d "$app/Contents/MacOS" && ! -L "$app/Contents/MacOS" && -f "$info" && ! -L "$info" ]] || return 1
    checked_tool plutil -lint -s "$info" || return 1
    [[ "$(checked_tool plutil -extract CFBundleIdentifier raw -o - "$info")" == io.github.belhetile.livewall \
        && "$(checked_tool plutil -extract CFBundleExecutable raw -o - "$info")" == LiveWall ]] || return 1
    for name in LiveWall lwctl lwinstall-publish; do
        binary="$app/Contents/MacOS/$name"
        [[ -f "$binary" && ! -L "$binary" && -x "$binary" ]] || return 1
        [[ "$(checked_tool lipo -archs "$binary")" == arm64 ]] || return 1
    done
    checked_tool codesign --verify --deep --strict "$app" &&
        checked_tool codesign --verify --strict "$app/Contents/MacOS/lwinstall-publish"
}

invoke_candidate() {
    # The exact validated original helper only; never sudo or remove quarantine.
    /usr/bin/env -i HOME="$HOME" PATH=/usr/bin:/bin LC_ALL=C "$@" </dev/null
}

# Shared with build.sh --install. No shell move, lock, staging, sudo or launch.
# The separate native helper owns a fresh private stage and one exclusive
# rename. A refusal is retained; no old installer or alternate path is tried.
install_bundle() (
    require_clean_installer_environment
    require_stopped
    local source="$1" destination="$2" prefix app_stamp ctl_stamp publisher_stamp state published
    [[ "$destination" == /Applications/LiveWall.app && "${source##*/}" == LiveWall.app \
        && -d "$source" && ! -L "$source" ]] || fail "Unexpected source or destination."
    prefix="$(cd -P -- "${source%/*}" && pwd -P)" || fail "Cannot verify the source parent."
    source="$prefix/LiveWall.app"
    app_stamp="$(candidate_stamp "$source")" || fail "Cannot identify the source bundle."
    ctl_stamp="$(candidate_stamp "$source/Contents/MacOS/lwctl")" || fail "The release has no verified fresh-install preflight."
    publisher_stamp="$(candidate_stamp "$source/Contents/MacOS/lwinstall-publish")" || fail "The release has no exclusive fresh installer."
    [[ -n "$app_stamp" && -n "$ctl_stamp" && -n "$publisher_stamp" ]] || fail "Unproved source identity."
    validate_candidate "$source" || fail "The original bundle failed identity, architecture or strict signature validation."
    [[ "$(candidate_stamp "$source")" == "$app_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwctl")" == "$ctl_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwinstall-publish")" == "$publisher_stamp" ]] || fail "Source identity changed."
    # The sentinel preserves the final newline of the fixed positive line.
    state="$(invoke_candidate "$source/Contents/MacOS/lwctl" manual-install-state && printf '\037')" ||
        fail "Fresh-install evidence is present or unknown. Do not quit, delete, move or replace earlier LiveWall data; supervised recovery is required."
    [[ "$state" == $'NO_RECOGNIZED_LOCAL_EVIDENCE\n\037' ]] || fail "Unexpected fresh-install observation; installation refused."
    require_clean_installer_environment
    require_stopped
    validate_candidate "$source" || fail "The original bundle changed before the exclusive installer."
    [[ "$(candidate_stamp "$source")" == "$app_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwctl")" == "$ctl_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwinstall-publish")" == "$publisher_stamp" ]] || fail "Source identity changed."
    published="$(invoke_candidate "$source/Contents/MacOS/lwinstall-publish" && printf '\037')" ||
        fail "Fresh installation refused or publication uncertain. Preserve any indicated stage; no replacement or bypass was attempted."
    [[ "$published" == $'FRESH_INSTALL_PUBLISHED\n\037' ]] || fail "Unexpected publication result; stop and preserve all evidence."
)

main() (
    local REPO="BelHetile/LiveWall"
    local APP="/Applications/LiveWall.app"
    local ASSET="LiveWall-macOS.zip"
    [[ "$(uname -s)" == "Darwin" ]] || fail "LiveWall runs on macOS only."
    [[ "$(uname -m)" == "arm64" ]] || fail "LiveWall needs a Mac with Apple Silicon."
    major="$(sw_vers -productVersion | cut -d. -f1)"
    ((major >= 15)) || fail "LiveWall needs macOS 15 Sequoia or newer (you have $(sw_vers -productVersion))."

    require_clean_installer_environment
    export PATH=/usr/bin:/bin:/usr/sbin:/sbin
    require_stopped
    say "Looking up the latest LiveWall release:"
    release="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest")" || true
    asset_url() {
        printf '%s\n' "$release" |
            grep -o "\"browser_download_url\": *\"[^\"]*/$1\"" |
            head -1 | sed -E 's/.*"(https[^"]+)"/\1/' || true
    }
    url="$(asset_url "$ASSET")"
    sums_url="$(asset_url SHA256SUMS.txt)"
    [[ -n "$url" ]] || fail "Could not find a release to download. See https://github.com/$REPO/releases"
    [[ -n "$sums_url" ]] || fail "The release has no SHA256SUMS.txt."

    umask 077
    tmp="$(mktemp -d)"
    tmp="$(cd -P -- "$tmp" && pwd -P)" || fail "Could not verify the private download directory."
    # Retain this download on refusal/uncertainty; cleanup only the exact
    # fresh download root on success, never any installer stage/lock.
    local download_identity
    download_identity="$(checked_tool stat -f '%d:%i:%u:%p' "$tmp")" || fail "Could not identify the private download root."
    [[ -n "$download_identity" && ! -L "$tmp" && -d "$tmp" ]] || fail "Invalid private download root."
    trap 'result=$?; if [[ $result == 0 && ! -L "$tmp" && -d "$tmp" && "$(checked_tool stat -f "%d:%i:%u:%p" "$tmp")" == "$download_identity" ]]; then rm -rf -- "$tmp"; else printf "Download retained: %s\n" "$tmp" >&2; fi' EXIT

    say "Downloading ${ASSET}:"
    curl -fL --progress-bar "$url" -o "$tmp/$ASSET"
    say "Verifying the download:"
    curl -fsSL "$sums_url" -o "$tmp/SHA256SUMS.txt" || fail "Could not download SHA256SUMS.txt."
    local expected="" line actual
    while IFS= read -r line; do
        if [[ "$line" =~ ^([0-9a-f]{64})[[:space:]][[:space:]]LiveWall-macOS\.zip$ ]]; then
            [[ -z "$expected" ]] || fail "Duplicate ZIP checksum."
            expected="${BASH_REMATCH[1]}"
        fi
    done < "$tmp/SHA256SUMS.txt"
    [[ -n "$expected" ]] || fail "SHA256SUMS.txt has no exact ZIP checksum."
    actual="$(/usr/bin/shasum -a 256 "$tmp/$ASSET")" || fail "Could not hash the download."
    [[ "${actual%% *}" == "$expected" ]] || fail "The download failed its integrity check."

    /usr/bin/ditto -x -k "$tmp/$ASSET" "$tmp"
    [[ -d "$tmp/LiveWall.app" ]] || fail "The download does not contain LiveWall.app."

    say "Fresh-only installation to /Applications:"
    install_bundle "$tmp/LiveWall.app" "$APP"

    say "Fresh installation published. Open LiveWall from Applications yourself using normal macOS approval."
    say "Command line: $APP/Contents/MacOS/lwctl --help"
)

# `curl | bash` has no BASH_SOURCE; sourcing from build.sh only defines helpers.
if [[ -z "${BASH_SOURCE[0]:-}" || "${BASH_SOURCE[0]}" == "$0" ]]; then
    main "$@"
fi
